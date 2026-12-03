//! Port of projectssheets.go.
//!
//! The Projects pane's sheets: a checkout's actions (CheckoutActionsSheet), the Herdr launch
//! (HerdrLaunchSheet) and the Herdr settings (HerdrConfigSheet). Each is a bordered popup with
//! focus stops: Tab and Shift-Tab move between them, Enter presses, Esc closes.
//!
//! Go's `v *projectsViewer` field is gone: the viewer is the owner the CloudSheet methods get,
//! and the other methods take it as a parameter.

use std::any::Any;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::*;

/// ProjectsSheetAct is what a click on a sheet's span does: Go's `func()` closures over the
/// sheet and its viewer, given both when they run. The A of the sheets' SheetFrame, PopupBox and
/// HomeButton (the column a PopupBox hit has is not used).
pub type ProjectsSheetAct<S> = Rc<dyn Fn(&mut S, &mut ProjectsViewer)>;

/// ProjectsSheet is a sheet of the Projects pane, with the id that tells it from the sheets
/// opened before it (Go compares the sheets' pointers).
pub trait ProjectsSheet: CloudSheet<ProjectsViewer> + 'static {
    fn sheet_id(&self) -> u64;
}

/// SHEET_IDS numbers the sheets as they are made.
static SHEET_IDS: AtomicU64 = AtomicU64::new(0);

/// next_sheet_id is the id of a new sheet.
fn next_sheet_id() -> u64 {
    SHEET_IDS.fetch_add(1, Ordering::Relaxed) + 1
}

/// sheet_act makes a closure a ProjectsSheetAct (Rust only: Rc::new alone doesn't coerce it).
fn sheet_act<S>(f: impl Fn(&mut S, &mut ProjectsViewer) + 'static) -> ProjectsSheetAct<S> {
    Rc::new(f)
}

/// ActionsSheet is the app's CheckoutActionsSheet: Clean build cache, and for a linked
/// worktree Delete worktree, which takes two presses.
pub struct ActionsSheet {
    pub sheet_frame: SheetFrame<ProjectsSheetAct<ActionsSheet>>,
    // by path: the sheet follows the checkout across states
    pub project: String,
    pub checkout: String,
    /// Rust only: see ProjectsSheet.
    pub id: u64,
}

/// The actions sheet's stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionsStop {
    ActionsStopClean,
    ActionsStopDelete,
    ActionsStopClose,
}

pub fn new_actions_sheet(v: &mut ProjectsViewer, project: &str, checkout: &str) -> ActionsSheet {
    v.armed.remove(&delete_worktree_key(checkout));
    let mut s = ActionsSheet {
        sheet_frame: SheetFrame::default(),
        project: project.to_string(),
        checkout: checkout.to_string(),
        id: next_sheet_id(),
    };
    // Close has the focus at first: Enter on a sheet just opened cleans or deletes nothing.
    s.sheet_frame.stop = s.stops(v).len() as i64 - 1;
    s
}

impl ActionsSheet {
    pub fn current(&self, v: &ProjectsViewer) -> Option<CheckoutRow> {
        v.checkout_of(&self.project, &self.checkout)
    }

    /// stops are the sheet's buttons in order. The main checkout has no Delete.
    pub fn stops(&self, v: &ProjectsViewer) -> Vec<ActionsStop> {
        if let Some(c) = self.current(v)
            && !c.is_main
        {
            return vec![
                ActionsStop::ActionsStopClean,
                ActionsStop::ActionsStopDelete,
                ActionsStop::ActionsStopClose,
            ];
        }
        vec![ActionsStop::ActionsStopClean, ActionsStop::ActionsStopClose]
    }

    pub fn focused(&self, v: &ProjectsViewer) -> ActionsStop {
        let stops = self.stops(v);
        let i = clamp_index(self.sheet_frame.stop, stops.len() as i64) as usize;
        stops.get(i).copied().unwrap_or(ActionsStop::ActionsStopClose)
    }

    pub fn close(&mut self, v: &mut ProjectsViewer) {
        v.close_sheet(self);
    }

    /// clean starts the cleaning and closes the sheet, as in the app: there is no confirm.
    pub fn clean(&mut self, v: &mut ProjectsViewer) {
        match self.current(v) {
            Some(c) if !c.cleaning => {}
            _ => return,
        }
        v.clear_cache(&self.project, &self.checkout);
        self.close(v);
    }

    /// press_delete is one press of Delete worktree: the second within ARM_WINDOW deletes and
    /// closes the sheet.
    pub fn press_delete(&mut self, v: &mut ProjectsViewer) {
        match self.current(v) {
            Some(c) if !c.is_main => {}
            _ => return,
        }
        if !v.confirm(&delete_worktree_key(&self.checkout)) {
            return;
        }
        v.delete_worktree(&self.project, &self.checkout);
        self.close(v);
    }

    /// press runs act through the guard, so a held key neither cleans again nor confirms the
    /// delete its first press armed. It does nothing once the sheet has closed.
    pub fn press(&mut self, v: &mut ProjectsViewer, act: ProjectsSheetAct<ActionsSheet>) {
        v.guarded(ProjectsViewer::on_sheet::<ActionsSheet>(self.id, act));
    }

    pub fn build(
        &self,
        v: &ProjectsViewer,
        rows: i64,
        cols: i64,
    ) -> Option<PopupBox<ProjectsSheetAct<ActionsSheet>>> {
        let c = self.current(v);
        let w = cols.min(68);
        let c = c.filter(|_| w >= 40 && rows >= 12)?;
        let focused = self.focused(v);
        let mut b = new_popup_box(&clip(&sanitize(&c.name()), w - 8), w);
        b.close_row(sheet_act(|s: &mut ActionsSheet, v| s.close(v)));
        b.add(&format!("{SGR_DIM}{}{SGR_RESET}", c.type_tag()));
        b.add(&format!("{SGR_DIM}{}{SGR_RESET}", clip_middle(&sanitize(&c.display_path()), b.inner)));
        b.add("");

        b.add(&format!("{SGR_BOLD}Clean build cache{SGR_RESET}"));
        sheet_text(
            &mut b,
            "Runs `./gradlew clean` (if present) and deletes the matching Xcode DerivedData. Frees build-cache space — safe to do, but the next build will be slower while it regenerates.",
            SGR_DIM,
            6,
        );
        let cache =
            clip(&format!("Cache here: {} of {}", format_size(c.cache_mb), format_size(c.size_mb)), b.inner);
        b.add(&format!("{SGR_DIM}{cache}{SGR_RESET}"));
        let mut clean = HomeButton {
            label: "Clean cache".to_string(),
            act: Some(sheet_act(|s: &mut ActionsSheet, v| s.clean(v))),
            focused: focused == ActionsStop::ActionsStopClean,
            ..Default::default()
        };
        if c.cleaning {
            (clean.label, clean.act) = ("Cleaning…".to_string(), None);
        }
        let mut row = String::new();
        sheet_button(&mut b, &mut row, clean);
        b.add(&row);
        b.add("");

        if c.is_main {
            sheet_text(
                &mut b,
                "This is the project's main checkout, so it can't be removed — only its build cache can be cleaned.",
                SGR_DIM,
                4,
            );
        } else {
            b.add(&format!("{SGR_BOLD}Delete worktree{SGR_RESET}"));
            if c.size_computed {
                b.add(&format!("{SGR_DIM}{} on disk{SGR_RESET}", format_size(c.size_mb)));
            }
            let mut del = HomeButton {
                label: "Delete worktree".to_string(),
                kind: BUTTON_CRITICAL,
                act: Some(sheet_act(|s: &mut ActionsSheet, v| s.press_delete(v))),
                focused: focused == ActionsStop::ActionsStopDelete,
                reserve: 0,
            };
            if v.is_armed(&delete_worktree_key(&self.checkout)) {
                (del.label, del.kind) = ("Confirm delete?".to_string(), BUTTON_ARMED);
            }
            row = String::new();
            sheet_button(&mut b, &mut row, del);
            b.add(&row);
        }
        b.add("");
        sheet_buttons(
            &mut b,
            vec![HomeButton {
                label: "Close".to_string(),
                act: Some(sheet_act(|s: &mut ActionsSheet, v| s.close(v))),
                focused: focused == ActionsStop::ActionsStopClose,
                ..Default::default()
            }],
        );
        Some(b)
    }
}

pub fn delete_worktree_key(checkout: &str) -> String {
    format!("delete:{checkout}")
}

impl CloudSheet<ProjectsViewer> for ActionsSheet {
    fn key(&mut self, v: &mut ProjectsViewer, k: &[u8]) {
        let n = self.stops(v).len() as i64;
        if is_esc(k) {
            self.close(v);
        } else if self.sheet_frame.hidden || self.sheet_frame.tab(k, n) {
        } else if is_enter(k) {
            match self.focused(v) {
                ActionsStop::ActionsStopClean => {
                    self.press(v, sheet_act(|s: &mut ActionsSheet, v| s.clean(v)))
                }
                ActionsStop::ActionsStopDelete => {
                    self.press(v, sheet_act(|s: &mut ActionsSheet, v| s.press_delete(v)))
                }
                ActionsStop::ActionsStopClose => {
                    self.press(v, sheet_act(|s: &mut ActionsSheet, v| s.close(v)))
                }
            }
        }
    }

    fn mouse(&mut self, v: &mut ProjectsViewer, m: MouseEvent) {
        if let Some((act, _)) = self.sheet_frame.click(m) {
            act(self, v);
        }
    }

    /// box_ is the sheet whole or not at all: with rows cut away, a button could be pressed
    /// without being on screen.
    fn box_(&mut self, v: &mut ProjectsViewer, rows: i64, cols: i64) -> (Vec<String>, i64, i64) {
        let b = self.build(v, rows, cols).filter(|b| (b.rows.len() as i64) < rows);
        self.sheet_frame.place(b, rows, cols)
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

impl ProjectsSheet for ActionsSheet {
    fn sheet_id(&self) -> u64 {
        self.id
    }
}

/// HerdrLaunchSheet is the app's HerdrLaunchSheet: the session's name, which labels the Herdr
/// tab and names the new worktree, and on the first launch the Claude command too.
pub struct HerdrLaunchSheet {
    pub sheet_frame: SheetFrame<ProjectsSheetAct<HerdrLaunchSheet>>,
    pub target: HerdrTarget,
    pub name: TextInput,
    pub command: TextInput,
    /// the command has not been confirmed yet: this sheet asks for it
    pub needs_config: bool,
    /// Rust only: see ProjectsSheet.
    pub id: u64,
}

/// The launch sheet's stops. The command is one only on the first launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchStop {
    LaunchStopName,
    LaunchStopCommand,
    LaunchStopCancel,
    LaunchStopOpen,
}

pub fn new_herdr_launch_sheet(v: &ProjectsViewer, target: HerdrTarget) -> HerdrLaunchSheet {
    let mut s = HerdrLaunchSheet {
        sheet_frame: SheetFrame::default(),
        target,
        name: TextInput::default(),
        command: TextInput::default(),
        needs_config: !v.herdr_configured,
        id: next_sheet_id(),
    };
    s.command.set(&v.claude_command());
    s
}

impl HerdrLaunchSheet {
    pub fn stops(&self) -> Vec<LaunchStop> {
        if self.needs_config {
            return vec![
                LaunchStop::LaunchStopName,
                LaunchStop::LaunchStopCommand,
                LaunchStop::LaunchStopCancel,
                LaunchStop::LaunchStopOpen,
            ];
        }
        vec![LaunchStop::LaunchStopName, LaunchStop::LaunchStopCancel, LaunchStop::LaunchStopOpen]
    }

    pub fn focused(&self) -> LaunchStop {
        let stops = self.stops();
        let i = clamp_index(self.sheet_frame.stop, stops.len() as i64) as usize;
        stops.get(i).copied().unwrap_or(LaunchStop::LaunchStopName)
    }

    pub fn focus(&mut self, stop: LaunchStop) {
        for (i, candidate) in self.stops().into_iter().enumerate() {
            if candidate == stop {
                self.sheet_frame.stop = i as i64;
            }
        }
    }

    pub fn close(&mut self, v: &mut ProjectsViewer) {
        v.close_sheet(self);
    }

    pub fn can_open(&self) -> bool {
        !self.name.string().trim().is_empty()
    }

    /// submit is ProjectsModel.confirmHerdrLaunch: the command is stored on the first launch, the
    /// tab is named, and the launch starts.
    pub fn submit(&mut self, v: &mut ProjectsViewer) {
        if !self.can_open() {
            return;
        }
        if self.needs_config {
            v.persist_herdr_command(&self.command.string());
        }
        self.close(v);
        let mut target = self.target.clone();
        target.tab_name = self.name.string().trim().to_string();
        v.launch_herdr(target);
    }

    pub fn press(&mut self, v: &mut ProjectsViewer, act: ProjectsSheetAct<HerdrLaunchSheet>) {
        v.guarded(ProjectsViewer::on_sheet::<HerdrLaunchSheet>(self.id, act));
    }

    pub fn build(&self, rows: i64, cols: i64) -> Option<PopupBox<ProjectsSheetAct<HerdrLaunchSheet>>> {
        let w = cols.min(68);
        if w < 40 || rows < 12 {
            return None;
        }
        let focused = self.focused();
        let mut b = new_popup_box("Open in Herdr", w);
        b.close_row(sheet_act(|s: &mut HerdrLaunchSheet, v| s.close(v)));
        b.add(&format!("{SGR_DIM}Name this session{SGR_RESET}"));
        b.add("");
        b.add(&format!("{SGR_BOLD}What are you working on?{SGR_RESET}"));
        sheet_field(
            &mut b,
            &self.name,
            "e.g. fix login flicker",
            focused == LaunchStop::LaunchStopName,
            sheet_act(|s: &mut HerdrLaunchSheet, _| s.focus(LaunchStop::LaunchStopName)),
        );
        sheet_text(&mut b, "Names the Herdr tab, and the new git worktree when starting one.", SGR_DIM, 2);
        b.add("");
        if self.needs_config {
            b.add(&format!("{SGR_BOLD}Claude command{SGR_RESET}"));
            sheet_text(
                &mut b,
                "Herdr runs this to start Claude Code. Saved for all projects — change it later from the gear in the Projects header.",
                SGR_DIM,
                4,
            );
            sheet_field(
                &mut b,
                &self.command,
                "",
                focused == LaunchStop::LaunchStopCommand,
                sheet_act(|s: &mut HerdrLaunchSheet, _| s.focus(LaunchStop::LaunchStopCommand)),
            );
            b.add("");
        }
        let mut open = HomeButton {
            label: "Open in Herdr".to_string(),
            kind: BUTTON_PRIMARY,
            focused: focused == LaunchStop::LaunchStopOpen,
            ..Default::default()
        };
        if self.can_open() {
            open.act = Some(sheet_act(|s: &mut HerdrLaunchSheet, v| s.submit(v)));
        }
        sheet_buttons(
            &mut b,
            vec![
                HomeButton {
                    label: "Cancel".to_string(),
                    act: Some(sheet_act(|s: &mut HerdrLaunchSheet, v| s.close(v))),
                    focused: focused == LaunchStop::LaunchStopCancel,
                    ..Default::default()
                },
                open,
            ],
        );
        Some(b)
    }
}

impl CloudSheet<ProjectsViewer> for HerdrLaunchSheet {
    fn key(&mut self, v: &mut ProjectsViewer, k: &[u8]) {
        let n = self.stops().len() as i64;
        if is_esc(k) {
            self.close(v);
        } else if self.sheet_frame.hidden || self.sheet_frame.tab(k, n) {
        } else if is_enter(k) {
            if self.focused() == LaunchStop::LaunchStopCancel {
                self.press(v, sheet_act(|s: &mut HerdrLaunchSheet, v| s.close(v)));
            } else {
                self.press(v, sheet_act(|s: &mut HerdrLaunchSheet, v| s.submit(v)));
            }
        } else if self.focused() == LaunchStop::LaunchStopName {
            self.name.handle(k);
        } else if self.focused() == LaunchStop::LaunchStopCommand {
            self.command.handle(k);
        }
    }

    fn mouse(&mut self, v: &mut ProjectsViewer, m: MouseEvent) {
        if let Some((act, _)) = self.sheet_frame.click(m) {
            act(self, v);
        }
    }

    fn box_(&mut self, _v: &mut ProjectsViewer, rows: i64, cols: i64) -> (Vec<String>, i64, i64) {
        let b = self.build(rows, cols);
        self.sheet_frame.place(b, rows, cols)
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

impl ProjectsSheet for HerdrLaunchSheet {
    fn sheet_id(&self) -> u64 {
        self.id
    }
}

/// HerdrConfigSheet is the app's HerdrConfigSheet: the Claude command Herdr runs, for every
/// project.
pub struct HerdrConfigSheet {
    pub sheet_frame: SheetFrame<ProjectsSheetAct<HerdrConfigSheet>>,
    pub command: TextInput,
    /// Rust only: see ProjectsSheet.
    pub id: u64,
}

/// The settings sheet's stops. Reset to default is one only while the command differs from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigStop {
    ConfigStopCommand,
    ConfigStopReset,
    ConfigStopCancel,
    ConfigStopSave,
}

pub fn new_herdr_config_sheet(v: &ProjectsViewer) -> HerdrConfigSheet {
    let mut s = HerdrConfigSheet {
        sheet_frame: SheetFrame::default(),
        command: TextInput::default(),
        id: next_sheet_id(),
    };
    s.command.set(&v.claude_command());
    s
}

impl HerdrConfigSheet {
    pub fn is_default(&self) -> bool {
        self.command.string().trim() == DEFAULT_HERDR_COMMAND
    }

    pub fn stops(&self) -> Vec<ConfigStop> {
        if self.is_default() {
            return vec![
                ConfigStop::ConfigStopCommand,
                ConfigStop::ConfigStopCancel,
                ConfigStop::ConfigStopSave,
            ];
        }
        vec![
            ConfigStop::ConfigStopCommand,
            ConfigStop::ConfigStopReset,
            ConfigStop::ConfigStopCancel,
            ConfigStop::ConfigStopSave,
        ]
    }

    pub fn focused(&self) -> ConfigStop {
        let stops = self.stops();
        let i = clamp_index(self.sheet_frame.stop, stops.len() as i64) as usize;
        stops.get(i).copied().unwrap_or(ConfigStop::ConfigStopCommand)
    }

    pub fn focus(&mut self, stop: ConfigStop) {
        for (i, candidate) in self.stops().into_iter().enumerate() {
            if candidate == stop {
                self.sheet_frame.stop = i as i64;
            }
        }
    }

    pub fn close(&mut self, v: &mut ProjectsViewer) {
        v.close_sheet(self);
    }

    /// reset puts the default command back in the field, where it can still be edited.
    pub fn reset(&mut self) {
        self.command.set(DEFAULT_HERDR_COMMAND);
        self.focus(ConfigStop::ConfigStopCommand);
    }

    /// save is ProjectsModel.saveHerdrConfig.
    pub fn save(&mut self, v: &mut ProjectsViewer) {
        v.persist_herdr_command(&self.command.string());
        self.close(v);
    }

    pub fn press(&mut self, v: &mut ProjectsViewer, act: ProjectsSheetAct<HerdrConfigSheet>) {
        v.guarded(ProjectsViewer::on_sheet::<HerdrConfigSheet>(self.id, act));
    }

    pub fn build(&self, rows: i64, cols: i64) -> Option<PopupBox<ProjectsSheetAct<HerdrConfigSheet>>> {
        let w = cols.min(68);
        if w < 40 || rows < 12 {
            return None;
        }
        let focused = self.focused();
        let mut b = new_popup_box("Open in Herdr", w);
        b.close_row(sheet_act(|s: &mut HerdrConfigSheet, v| s.close(v)));
        b.add(&format!("{SGR_DIM}Applies to all projects{SGR_RESET}"));
        b.add("");
        b.add(&format!("{SGR_BOLD}Claude command{SGR_RESET}"));
        sheet_text(
            &mut b,
            "Herdr opens a new tab in the project's Space and runs this to start Claude Code. On a project root that's a git repo, Jaca refreshes to latest and appends `--worktree`; in a worktree it just runs the command there.",
            SGR_DIM,
            6,
        );
        sheet_field(
            &mut b,
            &self.command,
            "",
            focused == ConfigStop::ConfigStopCommand,
            sheet_act(|s: &mut HerdrConfigSheet, _| s.focus(ConfigStop::ConfigStopCommand)),
        );
        if !self.is_default() {
            let mut row = String::new();
            sheet_button(
                &mut b,
                &mut row,
                HomeButton {
                    label: "Reset to default".to_string(),
                    act: Some(sheet_act(|s: &mut HerdrConfigSheet, _| s.reset())),
                    focused: focused == ConfigStop::ConfigStopReset,
                    ..Default::default()
                },
            );
            b.add(&row);
        }
        b.add("");
        sheet_buttons(
            &mut b,
            vec![
                HomeButton {
                    label: "Cancel".to_string(),
                    act: Some(sheet_act(|s: &mut HerdrConfigSheet, v| s.close(v))),
                    focused: focused == ConfigStop::ConfigStopCancel,
                    ..Default::default()
                },
                HomeButton {
                    label: "Save".to_string(),
                    kind: BUTTON_PRIMARY,
                    act: Some(sheet_act(|s: &mut HerdrConfigSheet, v| s.save(v))),
                    focused: focused == ConfigStop::ConfigStopSave,
                    reserve: 0,
                },
            ],
        );
        Some(b)
    }
}

impl CloudSheet<ProjectsViewer> for HerdrConfigSheet {
    fn key(&mut self, v: &mut ProjectsViewer, k: &[u8]) {
        let n = self.stops().len() as i64;
        if is_esc(k) {
            self.close(v);
        } else if self.sheet_frame.hidden || self.sheet_frame.tab(k, n) {
        } else if is_enter(k) {
            match self.focused() {
                ConfigStop::ConfigStopReset => {
                    self.press(v, sheet_act(|s: &mut HerdrConfigSheet, _| s.reset()))
                }
                ConfigStop::ConfigStopCancel => {
                    self.press(v, sheet_act(|s: &mut HerdrConfigSheet, v| s.close(v)))
                }
                _ => self.press(v, sheet_act(|s: &mut HerdrConfigSheet, v| s.save(v))),
            }
        } else if self.focused() == ConfigStop::ConfigStopCommand {
            self.command.handle(k);
        }
    }

    fn mouse(&mut self, v: &mut ProjectsViewer, m: MouseEvent) {
        if let Some((act, _)) = self.sheet_frame.click(m) {
            act(self, v);
        }
    }

    fn box_(&mut self, _v: &mut ProjectsViewer, rows: i64, cols: i64) -> (Vec<String>, i64, i64) {
        let b = self.build(rows, cols);
        self.sheet_frame.place(b, rows, cols)
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

impl ProjectsSheet for HerdrConfigSheet {
    fn sheet_id(&self) -> u64 {
        self.id
    }
}
