//! Port of cloudsession_popups.go.
//!
//! The session viewer's small popups: the forms for a custom time range and a template's name
//! (alerts and a sheet in the app), the Templates menu, and the label-key picker.
//!
//! Each popup is a CloudSheet<CloudViewer>: the viewer takes it out of `sheet` while it runs
//! and passes itself as the owner, so a popup reaches the viewer through that parameter (Go's
//! `v *cloudViewer` field and the closures that captured the viewer).

#![allow(clippy::type_complexity)]

use std::cmp::{max, min};
use std::collections::HashMap;
use std::rc::Rc;

use serde_json::{Value, json};

use crate::*;

/// CloudForm is a popup of text fields over a row of buttons. Enter in a field presses the
/// primary button; Esc and the cancel button close it.
pub struct CloudForm {
    pub title: String,
    pub labels: Vec<String>,
    pub fields: Vec<TextInput>,
    pub buttons: Vec<String>,
    pub primary: i64,
    pub cancel: i64,
    /// a field's index, then the buttons
    pub focus: i64,
    /// fields whose text didn't read, drawn in red
    pub bad: HashMap<i64, bool>,
    /// press is a button other than cancel; it reports whether the form closes.
    pub press: Option<Rc<dyn Fn(&mut CloudForm, &mut CloudViewer, i64) -> bool>>,
    pub done: CloudAct,

    // As last drawn (0-based).
    pub top: i64,
    pub left: i64,
    pub hits: Vec<BoxHit<Rc<dyn Fn(&mut CloudForm, &mut CloudViewer, i64)>>>,
}

impl CloudForm {
    pub fn value(&self, i: i64) -> String {
        match usize::try_from(i).ok().and_then(|i| self.fields.get(i)) {
            Some(field) => field.string(),
            None => String::new(),
        }
    }

    pub fn activate(&mut self, v: &mut CloudViewer, button: i64) {
        let close = button == self.cancel
            || match self.press.clone() {
                None => true,
                Some(press) => press(self, v, button),
            };
        if close {
            let done = self.done.clone();
            done(v);
        }
    }
}

impl CloudSheet<CloudViewer> for CloudForm {
    fn key(&mut self, owner: &mut CloudViewer, k: &[u8]) {
        let n = (self.fields.len() + self.buttons.len()) as i64;
        let fields = self.fields.len() as i64;
        if n == 0 {
            let done = self.done.clone();
            done(owner);
            return;
        }
        self.focus = clamp_index(self.focus, n);
        if is_esc(k) {
            let done = self.done.clone();
            done(owner);
        } else if k == b"\x1b[Z" || is_arrow_up(k) {
            self.focus = (self.focus - 1 + n) % n;
        } else if (k.len() == 1 && k[0] == b'\t') || is_arrow_down(k) {
            self.focus = (self.focus + 1) % n;
        } else if is_enter(k) {
            if self.focus < fields {
                self.activate(owner, self.primary);
            } else {
                self.activate(owner, self.focus - fields);
            }
        } else if self.focus < fields {
            let focus = self.focus;
            if self.fields[focus as usize].handle(k) {
                self.bad.remove(&focus);
            }
        } else if k.len() == 1 && k[0] == b' ' {
            self.activate(owner, self.focus - fields);
        }
    }

    fn mouse(&mut self, owner: &mut CloudViewer, m: MouseEvent) {
        if !m.press || m.button != 0 {
            return;
        }
        let (row, col) = (m.y - 1 - self.top, m.x - 1 - self.left);
        for i in (0..self.hits.len()).rev() {
            let h = &self.hits[i];
            if h.row == row && col >= h.x0 && col <= h.x1 {
                let act = h.act.clone();
                act(self, owner, col);
                return;
            }
        }
    }

    /// box_ draws the form centered in a pane rows by cols. A pane too small for it shows
    /// nothing, and Esc still closes it.
    fn box_(&mut self, _owner: &mut CloudViewer, rows: i64, cols: i64) -> (Vec<String>, i64, i64) {
        self.hits = Vec::new();
        let w = min(cols, 48);
        if w < 30 || rows < 5 {
            return (Vec::new(), 0, 0);
        }
        let mut b: PopupBox<FormAct> = new_popup_box(&self.title, w);
        for i in 0..self.fields.len() {
            let label = self.labels.get(i).cloned().unwrap_or_default();
            b.add(&format!("{SGR_DIM}{}{SGR_RESET}", clip(&label, b.inner)));
            let mut style = SGR_UNDER.to_string();
            if self.bad.get(&(i as i64)).copied().unwrap_or(false) {
                style = format!("{SGR_UNDER}{}", *SGR_RED);
            }
            let at = i as i64;
            let inner = b.inner;
            b.hit(0, inner - 1, Rc::new(move |f: &mut CloudForm, _: &mut CloudViewer, _: i64| f.focus = at));
            b.add(&render_field(&self.fields[i], &label, self.focus == at, b.inner, &style));
        }
        b.add("");
        // The buttons, at the right in the app's order.
        let mut total = 0;
        for label in &self.buttons {
            total += cell_width(label) + 2;
        }
        total += 2 * max(0, self.buttons.len() as i64 - 1);
        let mut row = " ".repeat(max(0, b.inner - total) as usize);
        let fields = self.fields.len() as i64;
        for (j, label) in self.buttons.iter().enumerate() {
            let j = j as i64;
            if j > 0 {
                row += "  ";
            }
            let mut style = SGR_UNDER.to_string();
            if self.focus == fields + j {
                style = format!("{SGR_BOLD}{SGR_REV}");
            }
            b.button(
                &mut row,
                &format!(" {label} "),
                &style,
                Rc::new(move |f: &mut CloudForm, v: &mut CloudViewer, _: i64| {
                    f.focus = fields + j;
                    f.activate(v, j);
                }),
            );
        }
        b.add(&row);
        let mut box_ = b.close();
        cut_box(&mut box_, rows);
        for h in b.hits {
            if h.row < box_.len() as i64 - 1 {
                self.hits.push(h);
            }
        }
        self.top = max(0, (rows - box_.len() as i64) / 2);
        self.left = max(0, (cols - w) / 2);
        (box_, self.top, self.left)
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

impl CloudViewer {
    /// new_form builds a form whose done closes the viewer's sheet. It needs no viewer, so a
    /// test's OPEN_LOG_NAME_SHEET can build one (Go's `v.newForm`).
    pub fn new_form(
        title: &str,
        labels: &[&str],
        values: &[&str],
        buttons: &[&str],
        primary: i64,
        cancel: i64,
        press: Option<Rc<dyn Fn(&mut CloudForm, &mut CloudViewer, i64) -> bool>>,
    ) -> CloudForm {
        let mut f = CloudForm {
            title: title.to_string(),
            labels: labels.iter().map(|s| s.to_string()).collect(),
            fields: Vec::new(),
            buttons: buttons.iter().map(|s| s.to_string()).collect(),
            primary,
            cancel,
            focus: 0,
            bad: HashMap::new(),
            press,
            done: Rc::new(|v: &mut CloudViewer| v.close_sheet()),
            top: 0,
            left: 0,
            hits: Vec::new(),
        };
        f.fields = (0..labels.len())
            .map(|i| {
                let mut t = TextInput::default();
                if let Some(value) = values.get(i) {
                    t.set(value);
                }
                t
            })
            .collect();
        f
    }

    /// open_custom_minutes is the app's Custom range alert. As there, Apply with anything but a
    /// positive whole number changes nothing.
    pub fn open_custom_minutes(&mut self) {
        let form = CloudViewer::new_form(
            "Custom range (minutes)",
            &["Minutes"],
            &["15"],
            &["Apply", "Cancel"],
            0,
            1,
            Some(Rc::new(|f: &mut CloudForm, v: &mut CloudViewer, _: i64| {
                if let Ok(m) = f.value(0).trim().parse::<i64>()
                    && m > 0
                {
                    v.set_range(CloudTimeRange { minutes: m, ..Default::default() });
                }
                true
            })),
        );
        self.sheet = Some(Box::new(form));
    }
}

/// CLOUD_DATE_LAYOUT is how the absolute range's fields read a local time.
pub const CLOUD_DATE_LAYOUT: &str = "2006-01-02 15:04";

impl CloudViewer {
    /// open_absolute_range is the app's Absolute time range sheet, its date pickers as text
    /// fields in local time. A field that doesn't read as a time is marked and the form stays
    /// open.
    pub fn open_absolute_range(&mut self) {
        let now = (self.now)();
        // Go's now.Add(-time.Hour) stays in time.Local, so the start takes the zone offset in
        // effect an hour ago (it differs from now's across a DST change).
        let start = go_time::local(&now.checked_sub_signed(chrono::TimeDelta::hours(1)).unwrap_or(now));
        let values = [go_time::format(&start, CLOUD_DATE_LAYOUT), go_time::format(&now, CLOUD_DATE_LAYOUT)];
        let form = CloudViewer::new_form(
            "Absolute time range",
            &["Start", "End"],
            &[values[0].as_str(), values[1].as_str()],
            &["Cancel", "Apply"],
            1,
            0,
            Some(Rc::new(|f: &mut CloudForm, v: &mut CloudViewer, _: i64| {
                let start = go_time::parse_in_local(CLOUD_DATE_LAYOUT, f.value(0).trim());
                let end = go_time::parse_in_local(CLOUD_DATE_LAYOUT, f.value(1).trim());
                if start.is_err() {
                    f.bad.insert(0, true);
                }
                if end.is_err() {
                    f.bad.insert(1, true);
                }
                let (Ok(start), Ok(end)) = (start, end) else { return false };
                v.set_range(CloudTimeRange { minutes: 0, start, end });
                true
            })),
        );
        self.sheet = Some(Box::new(form));
    }

    /// open_save_template is the app's Save query template alert.
    pub fn open_save_template(&mut self) {
        let form = CloudViewer::new_form(
            "Save query template",
            &["Template name"],
            &[],
            &["Save", "Cancel"],
            0,
            1,
            Some(Rc::new(|f: &mut CloudForm, v: &mut CloudViewer, _: i64| {
                let mut params = serde_json::Map::new();
                params.insert("name".to_string(), Value::from(f.value(0)));
                params.insert("query".to_string(), serde_json::to_value(&v.cfg.query).unwrap_or(Value::Null));
                if v.raw_mode {
                    params.insert("rawFilter".to_string(), Value::from(v.cfg.raw_filter.clone()));
                }
                let call = v.call.clone();
                call(v, "cloud.saveQueryTemplate", Value::Object(params));
                true
            })),
        );
        self.sheet = Some(Box::new(form));
    }

    /// open_save_sql_template is the SQL bar's Save SQL template alert.
    pub fn open_save_sql_template(&mut self) {
        let form = CloudViewer::new_form(
            "Save SQL template",
            &["Template name"],
            &[],
            &["Save", "Cancel"],
            0,
            1,
            Some(Rc::new(|f: &mut CloudForm, v: &mut CloudViewer, _: i64| {
                let params = json!({ "name": f.value(0), "sql": v.sql.text.string() });
                let call = v.call.clone();
                call(v, "cloud.saveSqlTemplate", params);
                true
            })),
        );
        self.sheet = Some(Box::new(form));
    }

    /// open_templates_menu is the bar's Templates menu: the saved templates under their
    /// heading, then saving the current query as one.
    pub fn open_templates_menu(&mut self, x: i64, y: i64) {
        let mut items: Vec<MenuItem<CloudAct>> = Vec::new();
        if !self.templates.is_empty() {
            items.push(MenuItem { label: "Saved".to_string(), act: None });
            for t in &self.templates {
                let template = t.clone();
                items.push(MenuItem {
                    label: sanitize(&t.name),
                    act: Some(Rc::new(move |v: &mut CloudViewer| v.apply_template(template.clone()))),
                });
            }
        }
        if !items.is_empty() {
            items.push(MenuItem::default()); // a rule only under the saved ones
        }
        items.push(MenuItem {
            label: "Save current as template…".to_string(),
            act: Some(Rc::new(|v: &mut CloudViewer| v.open_save_template())),
        });
        let mut menu = PopupMenu { x, y, items, ..Default::default() };
        menu.selected = -1;
        menu.move_(1); // the first item that does something: past the heading
        self.menu = Some(menu);
    }

    /// apply_template makes a saved template the session's query, or its raw filter, and
    /// applies it.
    pub fn apply_template(&mut self, t: CloudQueryTemplate) {
        // The conditions are edited in place from here on, so they can't be the template's own.
        // t is the caller's copy, so its query moves in whole.
        self.cfg.query = t.query;
        self.set_raw(!t.raw_filter.is_empty(), &t.raw_filter);
        self.apply();
    }
}

/// CloudKeyPicker is the app's LabelKeyPicker popover for one label condition: the detected keys
/// under a search field, favorites first. Enter or a click picks a key; Tab or a click on its
/// star pins it.
#[derive(Default)]
pub struct CloudKeyPicker {
    /// the condition's id
    pub cond: String,
    pub query: TextInput,
    pub selected: i64,

    // As last drawn (0-based).
    pub top: i64,
    pub left: i64,
    pub width: i64,
    pub height: i64,
    pub hits: Vec<BoxHit<Rc<dyn Fn(&mut CloudKeyPicker, &mut CloudViewer, i64)>>>,
}

impl CloudViewer {
    pub fn open_key_picker(&mut self, cond: &str) {
        self.sheet = Some(Box::new(CloudKeyPicker { cond: cond.to_string(), ..Default::default() }));
    }
}

impl CloudKeyPicker {
    /// keys is the detected keys, favorites first, narrowed by the search. It reads the
    /// viewer's project.
    pub fn keys(&self, project: &CloudProject) -> Vec<String> {
        let all = ordered_label_keys(&project.label_keys(), &project.favorite_label_keys());
        let q = cw_go_lower(self.query.string().trim());
        if q.is_empty() {
            return all;
        }
        all.into_iter().filter(|key| cw_go_lower(key).contains(&q)).collect()
    }

    /// current is the key the condition has now, in the viewer's query.
    pub fn current(&self, query: &CloudQuery) -> String {
        for c in &query.label_conditions {
            if c.id == self.cond {
                return c.key.clone();
            }
        }
        String::new()
    }

    pub fn pick(&mut self, v: &mut CloudViewer, key: &str) {
        for c in v.cfg.query.label_conditions.iter_mut() {
            if c.id == self.cond {
                c.key = key.to_string();
            }
        }
        v.close_sheet();
    }
}

impl CloudSheet<CloudViewer> for CloudKeyPicker {
    fn key(&mut self, owner: &mut CloudViewer, k: &[u8]) {
        let keys = self.keys(&owner.project);
        let n = keys.len() as i64;
        self.selected = clamp_index(self.selected, n);
        if is_esc(k) {
            owner.close_sheet();
        } else if is_arrow_up(k) {
            self.selected = clamp_index(self.selected - 1, n);
        } else if is_arrow_down(k) {
            self.selected = clamp_index(self.selected + 1, n);
        } else if is_enter(k) {
            if let Some(key) = keys.get(self.selected as usize) {
                self.pick(owner, key);
            }
        } else if k.len() == 1 && k[0] == b'\t' {
            if let Some(key) = keys.get(self.selected as usize) {
                owner.toggle_favorite(key);
            }
        } else if self.query.handle(k) {
            self.selected = 0;
        }
    }

    fn mouse(&mut self, owner: &mut CloudViewer, m: MouseEvent) {
        const WHEEL_UP: i64 = 64;
        const WHEEL_DOWN: i64 = 65;
        if !m.press {
            return;
        }
        let n = self.keys(&owner.project).len() as i64;
        match m.button {
            WHEEL_UP => self.selected = clamp_index(self.selected - 1, n),
            WHEEL_DOWN => self.selected = clamp_index(self.selected + 1, n),
            0 => {
                let (row, col) = (m.y - 1 - self.top, m.x - 1 - self.left);
                if row < 0 || row >= self.height || col < 0 || col >= self.width {
                    owner.close_sheet(); // a click outside closes the popover
                    return;
                }
                for i in (0..self.hits.len()).rev() {
                    let h = &self.hits[i];
                    if h.row == row && col >= h.x0 && col <= h.x1 {
                        let act = h.act.clone();
                        act(self, owner, col);
                        return;
                    }
                }
            }
            _ => {}
        }
    }

    fn box_(&mut self, owner: &mut CloudViewer, rows: i64, cols: i64) -> (Vec<String>, i64, i64) {
        self.hits = Vec::new();
        self.width = 0;
        self.height = 0;
        let w = min(cols, 44);
        if w < 24 || rows < 6 {
            return (Vec::new(), 0, 0);
        }
        let mut b: PopupBox<PickerAct> = PopupBox {
            w,
            inner: w - 4,
            rows: vec![format!("╭{}╮", "─".repeat((w - 2) as usize))],
            hits: Vec::new(),
        };
        let message = |b: &mut PopupBox<PickerAct>, text: &str| {
            for part in wrap_words(text, b.inner) {
                b.add(&format!("{SGR_DIM}{part}{SGR_RESET}"));
            }
        };
        if !owner.labels_detected() {
            message(&mut b, "No labels detected yet — run a session once.");
        } else {
            b.add(&render_field(&self.query, "Search labels…", true, b.inner, SGR_UNDER));
            b.add("");
            let keys = self.keys(&owner.project);
            self.selected = clamp_index(self.selected, keys.len() as i64);
            if keys.is_empty() {
                message(&mut b, &format!("No labels match “{}”.", sanitize(&self.query.string())));
            }
            let current = self.current(&owner.cfg.query);
            let room = (rows - 6).clamp(1, 10);
            let start = list_window(self.selected, room);
            let mut i = start;
            while i < keys.len() as i64 && i < start + room {
                let key = keys[i as usize].clone();
                let (mut star, mut star_style) = ("☆", SGR_DIM.to_string());
                if owner.is_favorite(&key) {
                    star = "★";
                    star_style = SGR_YELLOW.to_string();
                }
                let mut check = " ";
                if key == current {
                    check = "✓";
                }
                let name = fit(&sanitize(&key), max(1, b.inner - 4));
                let inner = b.inner;
                let picked = key.clone();
                b.hit(
                    2,
                    inner - 1,
                    Rc::new(move |p: &mut CloudKeyPicker, v: &mut CloudViewer, _: i64| p.pick(v, &picked)),
                );
                let at = i;
                let pinned = key.clone();
                b.hit(
                    0,
                    1,
                    Rc::new(move |p: &mut CloudKeyPicker, v: &mut CloudViewer, _: i64| {
                        p.selected = at;
                        v.toggle_favorite(&pinned);
                    }),
                );
                if i == self.selected {
                    b.add(&format!("{SGR_REV}{SGR_BOLD}{star} {name} {check}{SGR_RESET}"));
                } else {
                    b.add(&format!("{star_style}{star}{SGR_RESET} {name} {}{check}{SGR_RESET}", *SGR_GREEN));
                }
                i += 1;
            }
        }
        let mut box_ = b.close();
        cut_box(&mut box_, rows);
        for h in b.hits {
            if h.row < box_.len() as i64 - 1 {
                self.hits.push(h);
            }
        }
        self.width = w;
        self.height = box_.len() as i64;
        self.top = max(0, (rows - box_.len() as i64) / 2);
        self.left = max(0, (cols - w) / 2);
        (box_, self.top, self.left)
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// FormAct is what a click on a form's span does, with the form and the viewer.
type FormAct = Rc<dyn Fn(&mut CloudForm, &mut CloudViewer, i64)>;

/// PickerAct is what a click on the key picker's span does.
type PickerAct = Rc<dyn Fn(&mut CloudKeyPicker, &mut CloudViewer, i64)>;

/// cut_box keeps a box that is taller than rows inside them: the borders stay, and the rows
/// that don't fit are dropped.
fn cut_box(box_: &mut Vec<String>, rows: i64) {
    if box_.len() as i64 > rows && rows >= 1 {
        let last = box_.pop().unwrap_or_default();
        box_.truncate((rows - 1) as usize);
        box_.push(last);
    }
}
