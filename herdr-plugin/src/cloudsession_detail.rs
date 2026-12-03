//! Port of cloudsession_detail.go.
//!
//! The detail panel beside the list (the app's CloudLogDetailPanel): every field of the open
//! entry, each a row the keys can select, with the app's context-menu actions in a menu.

use std::cmp::{max, min};
use std::collections::BTreeMap;
use std::rc::Rc;

use crate::*;

/// CloudDetailMenu builds a detail row's context menu.
pub type CloudDetailMenu = Rc<dyn Fn(&mut CloudViewer) -> Vec<MenuItem<CloudAct>>>;

/// CloudDetailRow is one selectable row of the panel: its lines in the content, its menu, and
/// what Enter or a click does in place of the menu (a disclosure opens or closes). Both get the
/// viewer: `let menu = row.menu.clone(); let items = menu(self);`.
#[derive(Clone, Default)]
pub struct CloudDetailRow {
    pub first: i64,
    pub count: i64,
    pub menu: Option<CloudDetailMenu>,
    pub press: Option<CloudAct>,
}

/// CLOUD_DETAIL_LINES caps how many lines of one value the panel lays out.
pub const CLOUD_DETAIL_LINES: i64 = 400;

impl CloudViewer {
    /// open_detail shows an entry of the list in the panel and gives the panel the keys.
    pub fn open_detail(&mut self, seq: u64) {
        let (i, ok) = self.index_of(seq);
        if !ok {
            return;
        }
        let Some(e) = self.listed().get(i as usize).cloned() else { return };
        if !self.detail_on || self.detail.seq != e.seq {
            // The message folds again for each entry, as in the app.
            self.show_message = false;
            self.detail_row = 0;
            self.detail_top = 0;
        }
        self.detail = CloudEntry::clone(&e);
        self.detail_on = true;
        self.detail_keep = true;
        self.focus = CloudFocus::CloudDetail;
    }

    pub fn close_detail(&mut self) {
        self.detail_on = false;
        self.detail = CloudEntry::default();
        if self.focus == CloudFocus::CloudDetail {
            self.focus = CloudFocus::CloudList;
        }
    }

    /// open_detail_at_cursor is Enter on the list: the selection's entry, or with nothing
    /// selected the newest one on screen.
    pub fn open_detail_at_cursor(&mut self) {
        if self.listed().is_empty() {
            return;
        }
        let mut seq = self.sel.cursor;
        let (_, found) = self.index_of(seq);
        if !self.sel.on || self.sel.all || !found {
            let Some(newest) = self.newest_shown() else { return };
            seq = newest;
            self.select_entries(Selection { on: true, anchor: seq, cursor: seq, ..Default::default() });
        }
        self.open_detail(seq);
    }

    /// step_detail moves the panel to the entry before or after the open one.
    pub fn step_detail(&mut self, by: i64) {
        let n = self.listed().len() as i64;
        if n == 0 {
            return;
        }
        let (mut i, ok) = self.index_of(self.detail.seq);
        if !ok && by > 0 {
            i -= 1; // the open entry left the list: i is the one after it
        }
        let i = clamp_index(i + by, n);
        let Some(seq) = self.listed().get(i as usize).map(|e| e.seq) else { return };
        self.select_entries(Selection { on: true, anchor: seq, cursor: seq, ..Default::default() });
        self.reveal(i);
        self.open_detail(seq);
    }

    /// detail_key handles the panel's own keys and reports whether it took the key: j/k and the
    /// arrows move between rows, Enter opens a row's menu, [ and ] (or left and right) step to
    /// the neighboring entries, Tab gives the keys to the list, Esc closes the panel.
    pub fn detail_key(&mut self, k: &[u8]) -> bool {
        if !self.detail_on {
            self.focus = CloudFocus::CloudList;
            return false;
        }
        let rows = self.detail_rows.len() as i64;
        let nav = decode_nav(k);
        let plain = |dir: &str| nav.as_ref().is_some_and(|n| !n.shift && n.dir == dir);
        let step = |v: &mut CloudViewer, by: i64| {
            v.detail_row = clamp_index(v.detail_row + by, rows);
            v.detail_keep = true;
        };
        if is_esc(k) {
            self.close_detail();
            self.clear_selection();
        } else if k.len() == 1 && k[0] == b'\t' {
            self.focus = CloudFocus::CloudList;
        } else if is_up(k) {
            step(self, -1);
        } else if is_down(k) {
            step(self, 1);
        } else if is_page_up(k) {
            step(self, -max(1, self.detail_room / 2));
        } else if is_page_down(k) && !is_shift_page_down(k) {
            step(self, max(1, self.detail_room / 2));
        } else if is_enter(k) {
            self.detail_activate();
        } else if (k.len() == 1 && k[0] == b'[') || plain("left") {
            self.step_detail(-1);
        } else if (k.len() == 1 && k[0] == b']') || plain("right") {
            self.step_detail(1);
        } else {
            return false;
        }
        true
    }

    /// detail_activate is Enter on the selected row: its disclosure, else its menu under the
    /// row.
    pub fn detail_activate(&mut self) {
        let Some(row) = usize::try_from(self.detail_row).ok().and_then(|i| self.detail_rows.get(i)).cloned()
        else {
            return;
        };
        if let Some(press) = row.press {
            press(self);
        } else if let Some(menu) = row.menu {
            let items = menu(self);
            self.menu = Some(PopupMenu {
                x: self.detail_x0 + 3,
                y: self.detail_first + row.first - self.detail_top + 1,
                items,
                ..Default::default()
            });
        }
    }

    /// detail_click is a press on the panel: its header's buttons, a row's own button, or a
    /// row, which a left click selects (and opens, for a disclosure) and a right click opens the
    /// menu of.
    pub fn detail_click(&mut self, m: MouseEvent, right: bool) {
        self.focus = CloudFocus::CloudDetail;
        if m.y < self.detail_first {
            if right {
            } else if self.close_x0 > 0 && m.x >= self.close_x0 && m.x <= self.close_x1 {
                self.close_detail();
                self.clear_selection();
            } else if self.copy_x0 > 0 && m.x >= self.copy_x0 && m.x <= self.copy_x1 {
                let raw = self.detail.raw.clone();
                self.copy(&raw);
            }
            return;
        }
        let (line, col) = (self.detail_top + m.y - self.detail_first, m.x - self.detail_x0 - 1);
        if !right {
            for i in (0..self.detail_hits.len()).rev() {
                let h = &self.detail_hits[i];
                if h.row == line && col >= h.x0 && col <= h.x1 {
                    let act = h.act.clone();
                    act(self, col);
                    return;
                }
            }
        }
        for (i, row) in self.detail_rows.clone().into_iter().enumerate() {
            if line < row.first || line >= row.first + row.count {
                continue;
            }
            self.detail_row = i as i64;
            self.detail_keep = false;
            if right && let Some(menu) = row.menu {
                let items = menu(self);
                self.menu = Some(PopupMenu { x: m.x, y: m.y, items, ..Default::default() });
            } else if !right && let Some(press) = row.press {
                press(self);
            }
            return;
        }
    }

    /// filter_by_label is the app's "Filter by this value": any condition on the label gives
    /// way to one exact match, and the session restarts.
    pub fn filter_by_label(&mut self, scope: &str, key: &str, value: &str) {
        self.cfg.query = self.cfg.query.with_label_filter(scope, key, value);
        self.apply();
    }

    /// or_label is the app's "Add this value (OR)".
    pub fn or_label(&mut self, scope: &str, key: &str, value: &str) {
        self.cfg.query = self.cfg.query.or_label_filter(scope, key, value);
        self.apply();
    }

    pub fn filter_by_severity(&mut self, sev: i64) {
        self.cfg.query = self.cfg.query.with_severity_filter(sev);
        self.apply();
    }

    /// label_menu is a label row's context menu (the app's LabelRow.contextMenu).
    pub fn label_menu(&self, scope: &str, key: &str, value: &str) -> Vec<MenuItem<CloudAct>> {
        let mut favorite = format!("Favorite “{key}” (pin to top)");
        if self.is_favorite(key) {
            favorite = format!("Unfavorite “{key}”");
        }
        let (scope, key, value) = (scope.to_string(), key.to_string(), value.to_string());
        vec![
            MenuItem {
                label: "Copy value".to_string(),
                act: Some({
                    let value = value.clone();
                    dact(move |v| v.copy(&value))
                }),
            },
            MenuItem {
                label: sanitize(&format!("Copy “{key}={value}”")),
                act: Some({
                    let text = format!("{key}={value}");
                    dact(move |v| v.copy(&text))
                }),
            },
            MenuItem::default(),
            MenuItem {
                label: "Filter by this value".to_string(),
                act: Some({
                    let (scope, key, value) = (scope.clone(), key.clone(), value.clone());
                    dact(move |v| v.filter_by_label(&scope, &key, &value))
                }),
            },
            MenuItem {
                label: "Add this value (OR)".to_string(),
                act: Some({
                    let (scope, key, value) = (scope.clone(), key.clone(), value.clone());
                    dact(move |v| v.or_label(&scope, &key, &value))
                }),
            },
            MenuItem {
                label: "Open in new session".to_string(),
                act: Some({
                    let (scope, key, value) = (scope.clone(), key.clone(), value.clone());
                    dact(move |v| {
                        let fork = fork_adding_label(&v.cfg, &scope, &key, &value);
                        v.open_fork(fork);
                    })
                }),
            },
            MenuItem::default(),
            MenuItem { label: sanitize(&favorite), act: Some(dact(move |v| v.toggle_favorite(&key))) },
        ]
    }

    /// severity_menu is the severity's context menu.
    pub fn severity_menu(&self, sev: i64) -> Vec<MenuItem<CloudAct>> {
        let name = severity_title(sev);
        vec![
            MenuItem { label: "Copy".to_string(), act: Some(dact(move |v| v.copy(&severity_name(sev)))) },
            MenuItem {
                label: format!("Filter by {name}"),
                act: Some(dact(move |v| v.filter_by_severity(sev))),
            },
            MenuItem {
                label: format!("Open in new session ({name})"),
                act: Some(dact(move |v| {
                    let fork = fork_adding_severity(&v.cfg, sev);
                    v.open_fork(fork);
                })),
            },
        ]
    }

    /// detail_content lays the open entry out w cells wide: its lines, the selectable rows among
    /// them, and the clickable spans (by line and 0-based column). The sections are the app's,
    /// in its order; one whose value is missing is left out.
    pub fn detail_content(&self, w: i64) -> (Vec<String>, Vec<CloudDetailRow>, Vec<BoxHit<CloudColAct>>) {
        let e = &self.detail;
        let mut d = DetailDraw {
            lines: Vec::new(),
            rows: Vec::new(),
            hits: Vec::new(),
            w,
            text_w: max(1, w - 2), // after the two cells of a row's marker
            marked: self.focus == CloudFocus::CloudDetail,
            detail_row: self.detail_row,
        };

        // The message: one line until it is opened.
        d.disclosure(
            "MESSAGE",
            self.show_message,
            dact(|v| v.show_message = !v.show_message),
            "Copy message",
            &e.message,
        );
        if self.show_message {
            let mut message = e.message.clone();
            if message.is_empty() {
                message = "—".to_string();
            }
            let text = d.wrapped(&message);
            d.row(text, "", Some(copy_menu("Copy", &e.message)), None);
        } else {
            let mut preview = e.message.split('\n').next().unwrap_or("").to_string();
            if preview.is_empty() {
                preview = "—".to_string();
            }
            let text = vec![clip(&sanitize(&preview), d.text_w)];
            d.row(text, SGR_DIM, Some(copy_menu("Copy", &e.message)), Some(dact(|v| v.show_message = true)));
        }
        d.gap();

        d.heading("SEVERITY");
        let sev = e.severity;
        let menu: DetailMenu = Rc::new(move |v: &mut CloudViewer| v.severity_menu(sev));
        d.row(
            vec![format!("{} {} ", cloud_severity_badge(e.severity), severity_name(e.severity))],
            "",
            Some(menu),
            None,
        );
        d.gap();

        // The app's abbreviated date with the standard time, and the time alone for RECEIVED.
        d.field("TIME", &go_time::format(&e.time(), "Jan 2, 2006 at 3:04:05 PM"));

        let favorites = self.project.favorite_label_keys();
        let labels = |d: &mut DetailDraw, title: &str, values: &BTreeMap<String, String>, scope: &str| {
            if values.is_empty() {
                return;
            }
            d.heading(title);
            let keys: Vec<String> = values.keys().cloned().collect();
            let key_w = (d.text_w / 3).clamp(4, 24);
            // Favorite keys are pinned to the top here too.
            for key in ordered_label_keys(&keys, &favorites) {
                let value = values.get(&key).cloned().unwrap_or_default();
                let mut shown = sanitize(&value);
                if shown.is_empty() {
                    shown = "—".to_string();
                }
                let mut star = "  ".to_string();
                if self.is_favorite(&key) {
                    star = format!("{}★{SGR_RESET} ", *SGR_YELLOW);
                }
                // A long value wraps under itself, so a UUID or a URL can be read whole.
                let value_w = max(1, d.text_w - key_w - 3);
                let mut lines = Vec::new();
                let most = CLOUD_DETAIL_LINES * value_w;
                if shown.len() as i64 > most {
                    shown = shown.chars().take(most as usize).collect(); // no more than is laid out
                }
                for (i, part) in wrap_cells(&shown, value_w).into_iter().enumerate() {
                    if i as i64 == CLOUD_DETAIL_LINES {
                        break;
                    }
                    let mut head = " ".repeat((key_w + 3) as usize);
                    if i == 0 {
                        head = format!("{star}{}{}{SGR_RESET} ", *SGR_CYAN, fit(&sanitize(&key), key_w));
                    }
                    lines.push(head + &part);
                }
                let (scope, key) = (scope.to_string(), key.clone());
                let menu: DetailMenu = Rc::new(move |v: &mut CloudViewer| v.label_menu(&scope, &key, &value));
                d.row(lines, "", Some(menu), None);
            }
            d.gap();
        };
        labels(&mut d, "LABELS", &e.labels, LABEL_SCOPE_ENTRY);
        labels(&mut d, "RESOURCE LABELS", &e.resource_labels, LABEL_SCOPE_RESOURCE);

        if let Some(received) = e.receive_timestamp {
            d.field("RECEIVED", &go_time::format(&epoch_time(received), "3:04:05 PM"));
        }
        d.field("LOG", &e.log_id);
        let mut optional = |title: &str, value: &str| {
            if !value.is_empty() {
                d.field(title, value);
            }
        };
        optional("RESOURCE TYPE", &e.resource_type);
        optional("HTTP REQUEST", &e.http_request_summary);
        optional("TRACE", &e.trace);
        optional("SPAN", &e.span_id);
        optional("INSERT ID", &e.insert_id);

        d.disclosure("RAW JSON", self.show_raw, dact(|v| v.show_raw = !v.show_raw), "Copy JSON", &e.raw);
        if self.show_raw {
            let text = d.wrapped(&e.raw);
            d.row(text, "", Some(copy_menu("Copy JSON", &e.raw)), None);
        }
        (d.lines, d.rows, d.hits)
    }

    /// detail_column draws the panel w cells wide and n rows tall: its header with Copy JSON and
    /// the close button, then the content, scrolled to keep the selected row in view.
    pub fn detail_column(&mut self, w: i64, n: i64) -> Vec<String> {
        let mut out: Vec<String> = Vec::with_capacity(max(0, n) as usize);
        let blank = " ".repeat(max(0, w) as usize);
        self.detail_w = w;
        self.close_x0 = 0;
        self.close_x1 = 0;
        self.copy_x0 = 0;
        self.copy_x1 = 0;
        self.detail_rows = Vec::new();
        self.detail_hits = Vec::new();
        self.detail_first = self.list_top + 1;
        self.detail_room = max(0, n - 1);
        let esc = ESC_CLOSE.len() as i64;
        if w < esc + 4 || n < 2 {
            while (out.len() as i64) < n {
                out.push(blank.clone());
            }
            return out;
        }
        const TITLE: &str = "DETAILS";
        const COPY_JSON: &str = "Copy JSON";
        let copy_w = COPY_JSON.len() as i64;
        let mut title_w = w - esc - 2;
        let mut action = String::new();
        if title_w - copy_w > TITLE.len() as i64 + 1 {
            title_w -= copy_w + 1;
            action = format!("{SGR_UNDER}{COPY_JSON}{SGR_RESET} ");
            self.copy_x0 = self.detail_x0 + 1 + title_w;
            self.copy_x1 = self.copy_x0 + copy_w - 1;
        }
        self.close_x0 = self.detail_x0 + w - 1 - esc;
        self.close_x1 = self.close_x0 + esc - 1;
        out.push(format!(" {SGR_DIM}{}{SGR_RESET}{action}{} ", fit(TITLE, title_w), close_button(ESC_CLOSE)));

        let (mut lines, mut rows, mut hits) = self.detail_content(w - 1);
        let at = clamp_index(self.detail_row, rows.len() as i64);
        if at != self.detail_row {
            self.detail_row = at;
            (lines, rows, hits) = self.detail_content(w - 1);
        }
        let room = n - 1;
        if self.detail_keep
            && let Some(r) = usize::try_from(self.detail_row).ok().and_then(|i| rows.get(i))
        {
            if r.first <= self.detail_top {
                self.detail_top = max(0, r.first - 1); // with its heading
            }
            let last = r.first + min(r.count, room);
            if last > self.detail_top + room {
                self.detail_top = last - room;
            }
        }
        self.detail_top = max(0, min(self.detail_top, lines.len() as i64 - room));
        let mut i = self.detail_top;
        while i < lines.len() as i64 && (out.len() as i64) < n {
            let mut line = lines[i as usize].clone();
            if cell_width(&strip_sgr(&line)) > w - 1 {
                // a line the panel is too narrow for, plain and cut
                line = clip(&strip_sgr(&line), w - 1);
            }
            out.push(format!(" {}", pad_styled(&line, w - 1)));
            i += 1;
        }
        while (out.len() as i64) < n {
            out.push(blank.clone());
        }
        self.detail_rows = rows;
        self.detail_hits = hits;
        out
    }
}

/// DetailMenu is a detail row's menu, built when it opens (Go's `func() []menuItem`).
type DetailMenu = Rc<dyn Fn(&mut CloudViewer) -> Vec<MenuItem<CloudAct>>>;

/// dact coerces a closure to a CloudAct.
fn dact(f: impl Fn(&mut CloudViewer) + 'static) -> CloudAct {
    Rc::new(f)
}

/// copy_menu is a menu of one item that copies text.
fn copy_menu(label: &str, text: &str) -> DetailMenu {
    let (label, text) = (label.to_string(), text.to_string());
    Rc::new(move |_: &mut CloudViewer| {
        let text = text.clone();
        vec![MenuItem { label: label.clone(), act: Some(dact(move |v| v.copy(&text))) }]
    })
}

/// DetailDraw is what detail_content's closures share in Go: the lines, rows and spans laid
/// out so far, and the layout.
struct DetailDraw {
    lines: Vec<String>,
    rows: Vec<CloudDetailRow>,
    hits: Vec<BoxHit<CloudColAct>>,
    w: i64,
    text_w: i64,
    /// the panel has the keys, so the selected row is marked
    marked: bool,
    detail_row: i64,
}

impl DetailDraw {
    fn marker(&self) -> String {
        row_marker(self.marked && self.rows.len() as i64 == self.detail_row)
    }

    /// titled is a section's title: it stands out from its values, bold in the theme's accent,
    /// with a rule to the panel's edge.
    fn titled(&self, title: &str) -> String {
        format!("{}{}{SGR_RESET}", *SECTION_STYLE, clip(title, self.text_w))
    }

    fn rule(n: i64) -> String {
        if n < 2 {
            return " ".repeat(max(0, n) as usize);
        }
        format!(" {SGR_DIM}{}{SGR_RESET}", "─".repeat((n - 1) as usize))
    }

    fn heading(&mut self, title: &str) {
        let line = format!("  {}", self.titled(title));
        let rule = DetailDraw::rule(self.w - cell_width(&strip_sgr(&line)));
        self.lines.push(line + &rule);
    }

    fn row(&mut self, text: Vec<String>, style: &str, menu: Option<DetailMenu>, press: Option<CloudAct>) {
        let lead = self.marker();
        self.rows.push(CloudDetailRow {
            first: self.lines.len() as i64,
            count: text.len() as i64,
            menu,
            press,
        });
        for t in text {
            self.lines.push(format!("{lead}{style}{t}{SGR_RESET}"));
        }
    }

    fn gap(&mut self) {
        self.lines.push(String::new());
    }

    fn wrapped(&self, text: &str) -> Vec<String> {
        let mut out = wrap_cells(text, self.text_w);
        out.truncate(CLOUD_DETAIL_LINES as usize);
        if out.is_empty() {
            out = vec![String::new()];
        }
        out
    }

    fn field(&mut self, title: &str, value: &str) {
        self.heading(title);
        let text = self.wrapped(value);
        self.row(text, "", Some(copy_menu("Copy", value)), None);
        self.gap();
    }

    /// disclosure is a section's heading that opens and closes it, with a button at its right.
    fn disclosure(&mut self, title: &str, open: bool, toggle: CloudAct, action: &str, text: &str) {
        let chevron = if open { "▾" } else { "▸" };
        let mut line = self.marker() + &self.titled(&format!("{chevron} {title}"));
        let room = self.w - cell_width(&strip_sgr(&line)) - cell_width(action);
        if room >= 2 {
            let copied = text.to_string();
            let act: CloudColAct = Rc::new(move |v: &mut CloudViewer, _: i64| v.copy(&copied));
            self.hits.push(BoxHit {
                row: self.lines.len() as i64,
                x0: self.w - cell_width(action),
                x1: self.w - 1,
                act,
                drag: None,
            });
            line += &format!("{} {SGR_UNDER}{action}{SGR_RESET}", DetailDraw::rule(room - 1));
        } else {
            line += &DetailDraw::rule(self.w - cell_width(&strip_sgr(&line)));
        }
        self.rows.push(CloudDetailRow {
            first: self.lines.len() as i64,
            count: 1,
            menu: Some(copy_menu(action, text)),
            press: Some(toggle),
        });
        self.lines.push(line);
    }
}
