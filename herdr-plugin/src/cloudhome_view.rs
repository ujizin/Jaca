//! Port of cloudhome_view.go.
//!
//! The rows of the Cloud Logging home and the buttons drawn on them.
//!
//! The rows and buttons are generic over the action a click runs (`A`): the home's is
//! CloudHomeAct, the Projects pane's `Rc<dyn Fn(&mut ProjectsViewer)>`, a sheet's
//! `SheetAct<Sheet, Owner>`. They only store actions; the owner runs them.

use std::rc::Rc;

use crate::*;

/// HomeLine is one drawn row of the home.
#[derive(Debug, Clone)]
pub struct HomeLine<A> {
    pub text: String,
    /// the project this row draws, -1 for none
    pub item: i64,
    pub hits: Vec<HomeHit<A>>,
}

/// Go's zero homeLine (item 0, no hits), for `HomeLine { text, item, ..Default::default() }`.
impl<A> Default for HomeLine<A> {
    fn default() -> Self {
        HomeLine { text: String::new(), item: 0, hits: Vec::new() }
    }
}

/// HomeHit is a clickable span of a row: columns x0..x1 (1-based).
#[derive(Debug, Clone)]
pub struct HomeHit<A> {
    pub x0: i64,
    pub x1: i64,
    pub act: A,
}

pub fn plain_line<A>(text: &str) -> HomeLine<A> {
    HomeLine { text: text.to_string(), item: -1, hits: Vec::new() }
}

impl<A> HomeLine<A> {
    pub fn width(&self) -> i64 {
        cell_width(&strip_sgr(&self.text))
    }

    /// button appends a drawn button to the row. act is None for one that can't be pressed.
    pub fn button(&mut self, drawn: &str, act: Option<A>) {
        let x = self.width();
        self.text.push_str(drawn);
        if let Some(act) = act {
            let x1 = self.width();
            self.hits.push(HomeHit { x0: x + 1, x1, act });
        }
    }

    pub fn buttons(&mut self, buttons: Vec<HomeButton<A>>) {
        for (i, b) in buttons.into_iter().enumerate() {
            if i > 0 {
                self.text.push(' ');
            }
            let drawn = b.draw();
            self.button(&drawn, b.act);
        }
    }
}

// The kinds of button: an ordinary one, the row's main one, a destructive one, and a
// destructive one waiting for its second press.
pub const BUTTON_PLAIN: i64 = 0;
pub const BUTTON_PRIMARY: i64 = 1;
pub const BUTTON_CRITICAL: i64 = 2;
pub const BUTTON_ARMED: i64 = 3;

/// HomeButton is a button of the home or of a sheet. An act of None draws it disabled.
#[derive(Debug, Clone)]
pub struct HomeButton<A> {
    pub label: String,
    pub kind: i64,
    pub act: Option<A>,
    /// Enter presses it
    pub focused: bool,
    /// cells kept free after it, for a label that grows (Remove, Confirm?)
    pub reserve: i64,
}

/// Go's zero homeButton, for `HomeButton { label, kind, ..Default::default() }`.
impl<A> Default for HomeButton<A> {
    fn default() -> Self {
        HomeButton { label: String::new(), kind: BUTTON_PLAIN, act: None, focused: false, reserve: 0 }
    }
}

impl<A> HomeButton<A> {
    pub fn width(&self) -> i64 {
        cell_width(&self.label) + 2 + self.reserve
    }

    /// draw is the button: its label with a cell either side, underlined when ordinary, a block
    /// when it is the main one, red when destructive, dim when disabled, reversed under the cursor.
    pub fn draw(&self) -> String {
        let text = format!(" {} ", self.label);
        let pad = " ".repeat(self.reserve.max(0) as usize);
        if self.act.is_none() {
            return format!("{SGR_DIM}{text}{SGR_RESET}{pad}");
        }
        if self.kind == BUTTON_ARMED {
            return format!("{}{text}{SGR_RESET}{pad}", badge_style(&COLOR_RED));
        }
        if self.kind == BUTTON_CRITICAL && self.focused {
            return format!("\x1b[7;{}m{text}{SGR_RESET}{pad}", *COLOR_RED);
        }
        if self.kind == BUTTON_CRITICAL {
            return format!("{}{text}{SGR_RESET}{pad}", *SGR_RED);
        }
        if self.kind == BUTTON_PRIMARY && self.focused {
            return format!("{SGR_BOLD}{SGR_REV}{SGR_UNDER}{text}{SGR_RESET}{pad}");
        }
        if self.kind == BUTTON_PRIMARY {
            return format!("{SGR_BOLD}{SGR_REV}{text}{SGR_RESET}{pad}");
        }
        if self.focused {
            return format!("{SGR_REV}{text}{SGR_RESET}{pad}");
        }
        format!(" {SGR_UNDER}{}{SGR_RESET} {pad}", self.label)
    }
}

/// buttons_width is the width of buttons drawn a cell apart.
pub fn buttons_width<A>(buttons: &[HomeButton<A>]) -> i64 {
    let mut w = (buttons.len() as i64 - 1).max(0);
    for b in buttons {
        w += b.width();
    }
    w
}

/// fit_buttons leaves out buttons from the front until the rest fit in w cells. The last one,
/// the row's main action, goes last.
pub fn fit_buttons<A>(buttons: Vec<HomeButton<A>>, w: i64) -> Vec<HomeButton<A>> {
    let mut buttons = buttons;
    while !buttons.is_empty() && buttons_width(&buttons) > w {
        buttons.remove(0);
    }
    buttons
}

/// split_line is a row cols wide with a text at its left and buttons flush right. The text is
/// cut to the room the buttons leave, and left out when they leave none.
pub fn split_line<A>(
    prefix: &str,
    text: &str,
    style: &str,
    buttons: Vec<HomeButton<A>>,
    cols: i64,
    item: i64,
) -> HomeLine<A> {
    let mut line = HomeLine { text: prefix.to_string(), item, hits: Vec::new() };
    let room = cols - line.width();
    let buttons = fit_buttons(buttons, room);
    let bw = buttons_width(&buttons);
    let mut text_w = room - bw;
    if bw > 0 {
        text_w -= 2;
    }
    if text_w > 0 {
        line.text.push_str(&format!("{style}{}{SGR_RESET}", fit(text, text_w)));
    }
    if bw > 0 {
        let gap = (cols - line.width() - bw).max(0);
        line.text.push_str(&" ".repeat(gap as usize));
        line.buttons(buttons);
    }
    line
}

/// centered is a row with a text in the middle of cols cells.
pub fn centered<A>(text: &str, style: &str, cols: i64) -> HomeLine<A> {
    let text = clip(text, cols);
    plain_line(&format!(
        "{}{style}{text}{SGR_RESET}",
        " ".repeat(((cols - cell_width(&text)) / 2).max(0) as usize)
    ))
}

impl CloudHome {
    /// head_lines are the rows that stay put: the header (CloudLoggingHomeView.header), the banner
    /// for a missing or signed-out gcloud (authBanner), and a blank row.
    pub fn head_lines(&self, cols: i64) -> Vec<HomeLine<CloudHomeAct>> {
        let (mut from_url, mut add): (Option<CloudHomeAct>, Option<CloudHomeAct>) = (None, None);
        if self.available() {
            from_url = Some(home_act(|h: &mut CloudHome| h.open_url_sheet()));
            add = Some(home_act(|h: &mut CloudHome| h.open_add_sheet()));
        }
        let mut lines = vec![
            split_line(
                "",
                "CLOUD LOGGING",
                SGR_DIM,
                vec![
                    HomeButton {
                        label: "Re-check".into(),
                        act: Some(home_act(|h: &mut CloudHome| h.detect())),
                        ..Default::default()
                    },
                    HomeButton { label: "From URL…".into(), act: from_url, ..Default::default() },
                    HomeButton {
                        label: "Add project".into(),
                        kind: BUTTON_PRIMARY,
                        act: add,
                        ..Default::default()
                    },
                ],
                cols,
                -1,
            ),
            plain_line(&clip(&self.account_line(), cols)),
        ];
        let notice = |lines: &mut Vec<HomeLine<CloudHomeAct>>, title: &str, text: &str| {
            lines.push(plain_line(""));
            lines.push(plain_line(&format!("{}{SGR_BOLD}{}{SGR_RESET}", *SGR_YELLOW, clip(title, cols))));
            for part in wrap_words(text, cols) {
                lines.push(plain_line(&part));
            }
        };
        match self.state.auth_state.state.as_str() {
            CLOUD_AUTH_NOT_INSTALLED => notice(
                &mut lines,
                "gcloud not found",
                "The gcloud CLI wasn't found. Install the Google Cloud SDK, then click Re-check.",
            ),
            CLOUD_AUTH_NOT_AUTHENTICATED => {
                notice(
                    &mut lines,
                    "Authentication required",
                    "Sign in to gcloud in a terminal, then click Re-check.",
                );
                lines.extend(self.command_lines(cols));
            }
            _ => {}
        }
        lines.push(plain_line(""));
        lines
    }

    /// command_lines is the sign-in command in its own box with Copy, Open Terminal and Re-check
    /// beside it, or under it in a pane too narrow for both.
    pub fn command_lines(&self, cols: i64) -> Vec<HomeLine<CloudHomeAct>> {
        let buttons: Vec<HomeButton<CloudHomeAct>> = vec![
            HomeButton {
                label: "Copy".into(),
                act: Some(home_act(|h: &mut CloudHome| h.copy_command())),
                ..Default::default()
            },
            HomeButton {
                label: "Open Terminal".into(),
                act: Some(home_act(|h: &mut CloudHome| h.login())),
                ..Default::default()
            },
            HomeButton {
                label: "Re-check".into(),
                kind: BUTTON_PRIMARY,
                act: Some(home_act(|h: &mut CloudHome| h.detect())),
                ..Default::default()
            },
        ];
        let box_w = CLOUD_AUTH_COMMAND.len() as i64 + 4;
        if cols < box_w {
            let mut row = plain_line("");
            row.buttons(fit_buttons(buttons, cols));
            return vec![plain_line(&clip(CLOUD_AUTH_COMMAND, cols)), row];
        }
        let rule = "─".repeat((box_w - 2) as usize);
        let mid = plain_line(&format!("{SGR_DIM}│{SGR_RESET} {CLOUD_AUTH_COMMAND} {SGR_DIM}│{SGR_RESET}"));
        let mut lines = vec![
            plain_line(&format!("{SGR_DIM}╭{rule}╮{SGR_RESET}")),
            mid,
            plain_line(&format!("{SGR_DIM}╰{rule}╯{SGR_RESET}")),
        ];
        if box_w + 2 + buttons_width(&buttons) <= cols {
            lines[1].text.push_str("  ");
            lines[1].buttons(buttons);
            return lines;
        }
        let mut row = plain_line("");
        row.buttons(fit_buttons(buttons, cols));
        lines.push(row);
        lines
    }

    /// project_actions are a project row's buttons, in the order of the action constants.
    pub fn project_actions(&self, i: i64, p: &CloudProject) -> Vec<HomeButton<CloudHomeAct>> {
        let mut remove =
            HomeButton { label: "Remove".into(), kind: BUTTON_CRITICAL, reserve: 2, ..Default::default() };
        if self.is_armed(&remove_key(&p.project_id)) {
            remove = HomeButton { label: "Confirm?".into(), kind: BUTTON_ARMED, ..Default::default() };
        }
        let mut buttons: Vec<HomeButton<CloudHomeAct>> = vec![
            HomeButton { label: "Log names".into(), ..Default::default() },
            HomeButton { label: "Rename".into(), ..Default::default() },
            remove,
            HomeButton { label: "New session".into(), kind: BUTTON_PRIMARY, ..Default::default() },
        ];
        for (n, b) in buttons.iter_mut().enumerate() {
            let n = n as i64;
            b.focused = i == self.selected && n == self.action;
            b.act = Some(home_act(move |h: &mut CloudHome| {
                (h.selected, h.action) = (i, n);
                h.press(i, n);
            }));
        }
        buttons
    }

    /// body_lines are the rows that scroll: one card per project (CloudProjectCard) with a blank
    /// row between them, or the empty state. Before the first state arrives there is nothing to
    /// show, so nothing is drawn.
    pub fn body_lines(&self, cols: i64) -> Vec<HomeLine<CloudHomeAct>> {
        if !self.loaded {
            return Vec::new();
        }
        if self.state.projects.is_empty() {
            return self.empty_lines(cols);
        }
        let mut lines = Vec::new();
        for (i, p) in self.state.projects.iter().enumerate() {
            let i = i as i64;
            if i > 0 {
                lines.push(plain_line(""));
            }
            let marker = row_marker(i == self.selected);
            let actions = self.project_actions(i, p);
            let title = sanitize(&p.title());
            // The actions sit beside the title where that leaves the title room, else under the card.
            let beside = cols >= 2 + 16 + 2 + buttons_width(&actions);
            let mut under = Vec::new();
            if beside {
                lines.push(split_line(&marker, &title, SGR_BOLD, actions, cols, i));
            } else {
                lines.push(HomeLine {
                    text: format!("{marker}{SGR_BOLD}{}{SGR_RESET}", clip(&title, (cols - 2).max(0))),
                    item: i,
                    hits: Vec::new(),
                });
                under = actions;
            }
            lines.push(HomeLine {
                text: format!(
                    "{marker}{SGR_DIM}{}{SGR_RESET}",
                    clip_middle(&sanitize(&cloud_log_line(p)), (cols - 2).max(0))
                ),
                item: i,
                hits: Vec::new(),
            });
            if !beside {
                let mut row = HomeLine { text: marker.clone(), item: i, hits: Vec::new() };
                row.buttons(fit_buttons(under, (cols - 2).max(0)));
                lines.push(row);
            }
        }
        lines
    }

    /// empty_lines is the home with no projects (CloudLoggingHomeView.emptyState).
    pub fn empty_lines(&self, cols: i64) -> Vec<HomeLine<CloudHomeAct>> {
        let mut lines = vec![plain_line(""), centered("No GCP projects yet", SGR_BOLD, cols)];
        for part in wrap_words("Add a project id to start streaming its Cloud Logging.", cols) {
            lines.push(centered(&part, SGR_DIM, cols));
        }
        let mut add: Option<CloudHomeAct> = None;
        if self.available() {
            add = Some(home_act(|h: &mut CloudHome| h.open_add_sheet()));
        }
        let button = HomeButton {
            label: "Add project".into(),
            kind: BUTTON_PRIMARY,
            act: add,
            focused: true,
            reserve: 0,
        };
        let mut row = plain_line("");
        if button.width() <= cols {
            row.text = " ".repeat(((cols - button.width()) / 2) as usize);
            let drawn = button.draw();
            row.button(&drawn, button.act);
        }
        lines.push(plain_line(""));
        lines.push(row);
        lines
    }
}

/// cloud_log_line is a project's second row (CloudProjectCard.logLine).
pub fn cloud_log_line(p: &CloudProject) -> String {
    if !p.selected_log_name.is_empty() {
        return format!("{} · {}", p.project_id, cloud_log_id(&p.selected_log_name));
    }
    format!("{} · no log name selected", p.project_id)
}

/// home_act makes a closure a CloudHomeAct (Rust only: Rc::new alone doesn't coerce it).
fn home_act(f: impl Fn(&mut CloudHome) + 'static) -> CloudHomeAct {
    Rc::new(f)
}
