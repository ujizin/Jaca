//! Port of cloudsession_bar.go.
//!
//! The query builder bar under the toolbar (the app's CloudQueryBar). It edits the session's
//! query in place: text conditions, a minimum severity and label conditions, or the raw filter
//! of a session opened from a Logs Explorer URL. Nothing reaches gcloud until Apply.

use std::cmp::{max, min};
use std::collections::HashMap;
use std::rc::Rc;

use crate::*;

/// CloudStop is one focus stop of the bar: what it is, and for a condition's controls which one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CloudStop {
    pub kind: String,
    pub i: i64,
}

// The glyphs of the bar's icon buttons (the app's plus.circle.fill, minus.circle and
// chevron.down).
pub const CLOUD_GLYPH_ADD: &str = "⊕";
pub const CLOUD_GLYPH_REMOVE: &str = "⊖";
pub const CLOUD_GLYPH_CHEVRON: &str = "▾";

/// CLOUD_MODE_CELLS is the width of a match mode's label, the widest being "doesn't contain".
pub const CLOUD_MODE_CELLS: i64 = 15;

impl CloudViewer {
    /// toggle_bar shows the bar and gives it the keys, or hides it.
    pub fn toggle_bar(&mut self) {
        if self.show_bar {
            self.show_bar = false;
            if self.focus == CloudFocus::CloudBar {
                self.focus = CloudFocus::CloudList;
            }
            return;
        }
        self.show_bar = true;
        self.focus = CloudFocus::CloudBar;
        if let Some(first) = self.stops().into_iter().next() {
            self.bar_stop = first;
        }
    }

    /// labels_detected is whether the project has label keys for the selected log name. Without
    /// any the app shows a hint in place of the label conditions.
    pub fn labels_detected(&self) -> bool {
        !self.project.label_keys().is_empty()
    }

    /// stops is the bar's focus stops in drawing order.
    pub fn stops(&self) -> Vec<CloudStop> {
        let mut out = Vec::new();
        let mut add = |kind: &str, i: i64| out.push(CloudStop { kind: kind.to_string(), i });
        if self.raw_mode {
            add("builder", 0);
            add("raw", 0);
        } else {
            let q = &self.cfg.query;
            let n = q.text_conditions.len() as i64;
            for i in 0..n {
                add("tmode", i);
                add("tvalue", i);
                add("tdel", i);
                if i < n - 1 {
                    add("tcomb", i);
                }
            }
            add("tadd", 0);
            for i in 0..=CLOUD_COMMON_SEVERITIES.len() as i64 {
                add("sev", i);
            }
            if self.labels_detected() {
                add("ladd", 0);
                if q.label_conditions.len() > 1 {
                    add("lcomb", 0);
                }
                for i in 0..q.label_conditions.len() as i64 {
                    add("lkey", i);
                    add("lmode", i);
                    add("lvalue", i);
                    add("ldel", i);
                }
            }
        }
        add("apply", 0);
        add("reset", 0);
        add("templates", 0);
        add("query", 0);
        out
    }

    /// input is the text field of a condition's value, kept by the condition's id. It takes the
    /// value again when the query was replaced under it (a template, Reset, a detail action).
    pub fn input(&mut self, id: &str, value: &str) -> &mut TextInput {
        input_in(&mut self.inputs, id, value)
    }

    /// set_raw switches between the raw filter and the builder, and sets the raw filter's text.
    pub fn set_raw(&mut self, on: bool, text: &str) {
        self.raw_mode = on;
        self.cfg.raw_filter = text.to_string();
        if self.raw.string() != text {
            self.raw.set(text);
        }
    }
}

/// next_match_mode is the mode after this one, in the app's menu order.
pub fn next_match_mode(mode: &str) -> String {
    for (i, m) in CLOUD_MATCH_MODES.iter().enumerate() {
        if *m == mode {
            return CLOUD_MATCH_MODES[(i + 1) % CLOUD_MATCH_MODES.len()].to_string();
        }
    }
    CLOUD_MATCH_MODES[0].to_string()
}

impl CloudViewer {
    /// bar_activate is Enter or a click on the focused stop.
    pub fn bar_activate(&mut self) {
        let s = self.bar_stop.clone();
        let i = s.i;
        let at = usize::try_from(i).ok();
        let q = &mut self.cfg.query;
        match s.kind.as_str() {
            "tmode" => {
                if let Some(c) = at.and_then(|i| q.text_conditions.get_mut(i)) {
                    c.mode = next_match_mode(&or_default(&c.mode, CLOUD_MATCH_CONTAINS));
                }
            }
            "tdel" => {
                if let Some(i) = at.filter(|&i| i < q.text_conditions.len()) {
                    q.text_conditions.remove(i);
                    self.bar_stop = CloudStop { kind: "tadd".to_string(), i: 0 };
                }
            }
            "tcomb" => q.text_combine_or = !q.text_combine_or,
            "tadd" => {
                q.text_conditions.push(new_text_condition());
                let n = q.text_conditions.len() as i64;
                self.bar_stop = CloudStop { kind: "tvalue".to_string(), i: n - 1 };
            }
            "sev" => {
                // Unlike the toolbar's chips this waits for Apply.
                q.severity_set = Vec::new();
                q.min_severity = None;
                if i >= 1 && i <= CLOUD_COMMON_SEVERITIES.len() as i64 {
                    q.min_severity = Some(CLOUD_COMMON_SEVERITIES[(i - 1) as usize]);
                }
            }
            "ladd" => {
                let keys = self.project.label_keys();
                let Some(first) = keys.first() else { return };
                let mut c = new_label_condition();
                c.key = first.clone();
                let q = &mut self.cfg.query;
                q.label_conditions.push(c);
                let n = q.label_conditions.len() as i64;
                self.bar_stop = CloudStop { kind: "lvalue".to_string(), i: n - 1 };
            }
            "lcomb" => q.label_combine_or = !q.label_combine_or,
            "lkey" => {
                if let Some(c) = at.and_then(|i| q.label_conditions.get(i)) {
                    let id = c.id.clone();
                    self.open_key_picker(&id);
                }
            }
            "lmode" => {
                if let Some(c) = at.and_then(|i| q.label_conditions.get_mut(i)) {
                    c.mode = next_match_mode(&or_default(&c.mode, CLOUD_MATCH_EXACT));
                }
            }
            "ldel" => {
                if let Some(i) = at.filter(|&i| i < q.label_conditions.len()) {
                    q.label_conditions.remove(i);
                    self.bar_stop = CloudStop { kind: "ladd".to_string(), i: 0 };
                }
            }
            "apply" => self.apply(),
            "reset" => {
                self.cfg.query = new_cloud_query();
                self.set_raw(false, "");
                self.apply();
            }
            "builder" => {
                self.set_raw(false, "");
                self.bar_stop = CloudStop { kind: "apply".to_string(), i: 0 };
                self.apply();
            }
            "templates" => {
                let (x, y) = self.anchor("templates");
                self.open_templates_menu(x, y);
            }
            "query" => self.show_query = !self.show_query,
            _ => {}
        }
    }

    /// stop_input is the text field under the focused stop and where its text goes (the
    /// condition's value), None for a stop that isn't a value field.
    pub fn stop_input(&mut self) -> Option<(&mut TextInput, &mut String)> {
        let s = &self.bar_stop;
        let at = usize::try_from(s.i).ok()?;
        let q = &mut self.cfg.query;
        let (id, value) = match s.kind.as_str() {
            "tvalue" => {
                let c = q.text_conditions.get_mut(at)?;
                (c.id.clone(), &mut c.value)
            }
            "lvalue" => {
                let c = q.label_conditions.get_mut(at)?;
                (c.id.clone(), &mut c.value)
            }
            _ => return None,
        };
        let input = input_in(&mut self.inputs, &id, value);
        Some((input, value))
    }

    /// bar_key: Tab, Shift-Tab and the arrows move between the stops, Enter or space presses
    /// one, and in a field other keys edit it. Esc gives the keys back to the list.
    pub fn bar_key(&mut self, k: &[u8]) {
        let stops = self.stops();
        let mut at = 0;
        for (i, s) in stops.iter().enumerate() {
            if *s == self.bar_stop {
                at = i as i64;
            }
        }
        let n = stops.len() as i64;
        let Some(current) = stops.get(at as usize) else { return };
        self.bar_stop = current.clone();
        let step = |by: i64| stops[((at + by + n) % n) as usize].clone();
        let kind = self.bar_stop.kind.clone();
        let nav = decode_nav(k);
        if is_esc(k) {
            self.focus = CloudFocus::CloudList;
        } else if k == b"\x1b[Z" {
            // Shift-Tab
            self.bar_stop = step(-1);
        } else if k.len() == 1 && k[0] == b'\t' {
            self.bar_stop = step(1);
        } else if kind == "raw" {
            // The arrows move inside the filter's text, so only Tab leaves it.
            self.raw.handle(k, 5);
            self.cfg.raw_filter = self.raw.string();
        } else if is_arrow_up(k) {
            self.bar_stop = step(-1);
        } else if is_arrow_down(k) {
            self.bar_stop = step(1);
        } else if kind == "tvalue" || kind == "lvalue" {
            if is_enter(k) {
                // Stays in the field: the next stop is the condition's remove control, and a
                // second Enter would delete what was just typed.
                return;
            }
            if let Some((input, value)) = self.stop_input()
                && input.handle(k)
            {
                *value = input.string();
            }
        } else if is_enter(k) || (k.len() == 1 && k[0] == b' ') {
            self.bar_activate();
        } else if nav.as_ref().is_some_and(|n| n.dir == "left") {
            self.bar_stop = step(-1);
        } else if nav.as_ref().is_some_and(|n| n.dir == "right") {
            self.bar_stop = step(1);
        }
    }

    /// bar_click is a click on the bar at a screen cell.
    pub fn bar_click(&mut self, x: i64, y: i64) {
        let (row, col) = (y - self.bar_top, x - 1);
        self.focus = CloudFocus::CloudBar;
        if self.raw_first >= 0 && row >= self.raw_first && row < self.raw_first + self.raw_height && col >= 1
        {
            self.bar_stop = CloudStop { kind: "raw".to_string(), i: 0 };
            self.raw.click(row - self.raw_first, col - 1);
            return;
        }
        for i in (0..self.bar_hits.len()).rev() {
            let h = &self.bar_hits[i];
            if h.row == row && col >= h.x0 && col <= h.x1 {
                let act = h.act.clone();
                act(self, col);
                return;
            }
        }
    }

    /// bar_lines draws the bar w cells wide in at most budget rows. When it is taller than that
    /// the rows around the focused stop are the ones shown.
    pub fn bar_lines(&mut self, w: i64, budget: i64) -> Vec<String> {
        let focus_stop = (self.focus == CloudFocus::CloudBar).then(|| self.bar_stop.clone());
        let mut d = BarDraw { c: FormColumn { w, ..Default::default() }, focus_line: 0, focus_stop };
        self.raw_first = -1;
        let header = |title: &str| format!(" {SGR_DIM}{title}{SGR_RESET}");
        let plain = SGR_UNDER;
        let focused = &format!("{SGR_BOLD}{SGR_REV}");
        let chip_on = SGR_REV;
        let chip_at = &format!("{SGR_REV}{SGR_BOLD}{SGR_UNDER}");
        let combine = |or: bool| if or { " OR " } else { " AND " };
        // The value field takes what the row's other controls leave, up to the app's width.
        let value_width = |used: i64| (w - used - 3).clamp(8, 40);

        let q = self.cfg.query.clone();
        if self.raw_mode {
            let mut row = header("RAW FILTER (from URL)");
            d.trailing(&mut row, "Use builder instead", plain, focused, "builder", 0);
            d.c.add(&row);
            let height = (self.raw.lines.len() as i64).clamp(2, 6);
            let active = d.on("raw", 0);
            self.raw_first = d.c.lines.len() as i64;
            self.raw_height = height;
            let mut view = self.raw.view(w - 2, height, active);
            if !view.is_empty() && self.raw.string().is_empty() && !active {
                view[0] = format!("{SGR_DIM}{}{SGR_RESET}", fit("Cloud Logging filter…", w - 2));
            }
            for line in view {
                d.c.add(&format!(" {line}"));
            }
        } else {
            d.c.add(&header("TEXT PAYLOAD"));
            let n = q.text_conditions.len();
            for (i, cond) in q.text_conditions.iter().enumerate() {
                let i = i as i64;
                let mut row = " ".to_string();
                let mode =
                    fit(&match_mode_label(&or_default(&cond.mode, CLOUD_MATCH_CONTAINS)), CLOUD_MODE_CELLS);
                d.button(&mut row, &mode, plain, focused, "tmode", i);
                row += " ";
                let fw = value_width(cell_width(&strip_sgr(&row)));
                let t = self.input(&cond.id, &cond.value).clone();
                d.field(&mut row, &t, "text…", fw, "tvalue", i);
                row += " ";
                d.button(&mut row, CLOUD_GLYPH_REMOVE, SGR_DIM, focused, "tdel", i);
                d.c.add(&row);
                // The combiner sits between conditions, as in the app.
                if (i as usize) + 1 < n {
                    let mut row = "  ".to_string();
                    d.button(&mut row, combine(q.text_combine_or), chip_on, chip_at, "tcomb", i);
                    let mut hint = "match all of these";
                    if q.text_combine_or {
                        hint = "match any of these";
                    }
                    d.c.add(&format!("{row} {SGR_DIM}{hint}{SGR_RESET}"));
                }
            }
            let mut add = "Add a text filter";
            if q.text_conditions.is_empty() {
            } else if q.text_combine_or {
                add = "Add another (OR)";
            } else {
                add = "Add another (AND)";
            }
            let mut row = " ".to_string();
            d.button(&mut row, &format!("{CLOUD_GLYPH_ADD} {add}"), &SGR_GREEN, focused, "tadd", 0);
            d.c.add(&row);

            d.c.add(&header("MIN SEVERITY"));
            let mut row = " ".to_string();
            for i in 0..=CLOUD_COMMON_SEVERITIES.len() {
                let (mut label, mut selected) =
                    ("Any".to_string(), q.min_severity.is_none() && q.severity_set.is_empty());
                if i > 0 {
                    let sev = CLOUD_COMMON_SEVERITIES[i - 1];
                    label = severity_title(sev);
                    selected = q.severity_set.is_empty() && q.min_severity == Some(sev);
                }
                let (mut style, mut at) = ("", format!("{SGR_BOLD}{SGR_UNDER}"));
                if selected {
                    style = chip_on;
                    at = chip_at.clone();
                }
                d.button(&mut row, &format!(" {label} "), style, &at, "sev", i as i64);
                row += " ";
            }
            d.c.add(&row);

            let mut row = header("LABELS") + " ";
            if self.labels_detected() {
                d.button(&mut row, CLOUD_GLYPH_ADD, &SGR_GREEN, focused, "ladd", 0);
                if q.label_conditions.len() > 1 {
                    d.trailing(&mut row, combine(q.label_combine_or), chip_on, chip_at, "lcomb", 0);
                }
                d.c.add(&row);
                let key_w = (w / 4).clamp(6, 24);
                for (i, cond) in q.label_conditions.iter().enumerate() {
                    let i = i as i64;
                    let mut row = " ".to_string();
                    let (mut key, mut key_style) = (sanitize(&cond.key), plain.to_string());
                    if key.is_empty() {
                        key = "key…".to_string();
                        key_style = format!("{SGR_DIM}{SGR_UNDER}");
                    }
                    d.button(
                        &mut row,
                        &format!("{} {CLOUD_GLYPH_CHEVRON}", fit(&key, key_w)),
                        &key_style,
                        focused,
                        "lkey",
                        i,
                    );
                    row += " ";
                    let mode =
                        fit(&match_mode_label(&or_default(&cond.mode, CLOUD_MATCH_EXACT)), CLOUD_MODE_CELLS);
                    d.button(&mut row, &mode, plain, focused, "lmode", i);
                    row += " ";
                    let fw = value_width(cell_width(&strip_sgr(&row)));
                    let t = self.input(&cond.id, &cond.value).clone();
                    d.field(&mut row, &t, "value…", fw, "lvalue", i);
                    row += " ";
                    d.button(&mut row, CLOUD_GLYPH_REMOVE, SGR_DIM, focused, "ldel", i);
                    d.c.add(&row);
                }
            } else {
                d.c.add(&format!("{row}{SGR_DIM}{CLOUD_GLYPH_ADD}{SGR_RESET}"));
                const HINT: &str = "No labels detected yet — run a session once so Jaca can auto-detect this log's label keys.";
                for part in wrap_words(HINT, w - 2) {
                    d.c.add(&format!(" {SGR_DIM}{part}{SGR_RESET}"));
                }
            }
        }

        // The footer: Apply, Reset, Templates, and the query at the right.
        let mut apply = " Apply ";
        if self.active() {
            apply = " Apply (restart) ";
        }
        let mut row = " ".to_string();
        d.button(
            &mut row,
            apply,
            &format!("{}{SGR_UNDER}", *SGR_GREEN),
            &badge_style(&COLOR_GREEN),
            "apply",
            0,
        );
        row += "  ";
        d.button(&mut row, "Reset", plain, focused, "reset", 0);
        row += "  ";
        let templates_line = d.c.lines.len() as i64;
        let templates_x = cell_width(&strip_sgr(&row));
        d.button(&mut row, &format!("Templates {CLOUD_GLYPH_CHEVRON}"), plain, focused, "templates", 0);
        let mut show = "Show query";
        if self.show_query {
            show = "Hide query";
        }
        d.trailing(&mut row, show, plain, focused, "query", 0);
        d.c.add(&row);
        if self.show_query {
            // What the app shows: the filter the first query would run now, time clause included.
            let mut filter = build_cloud_filter(&self.cfg, (self.now)());
            if filter.is_empty() {
                filter = "(no filter)".to_string();
            }
            for part in wrap_cells(&filter, w - 2) {
                d.c.add(&format!(" {SGR_DIM}{part}{SGR_RESET}"));
            }
        }

        let BarDraw { c, focus_line, .. } = d;
        let mut lines = c.lines;
        let mut start = 0;
        let total = lines.len() as i64;
        if total > budget {
            if focus_line >= budget {
                start = focus_line - budget + 1;
            }
            start = max(0, min(start, total - budget));
            lines = lines.into_iter().skip(start as usize).take(max(0, budget) as usize).collect();
        }
        self.bar_hits = Vec::new();
        for mut h in c.hits {
            h.row -= start;
            if h.row >= 0 && h.row < lines.len() as i64 {
                self.bar_hits.push(h);
            }
        }
        if self.raw_first >= 0 {
            self.raw_first -= start;
        }
        self.anchors
            .insert("templates".to_string(), [templates_x + 1, self.bar_top + templates_line - start + 1]);
        lines
    }
}

/// input_in is input over the fields map alone, so a caller can hold the condition's value
/// beside it.
fn input_in<'a>(inputs: &'a mut HashMap<String, TextInput>, id: &str, value: &str) -> &'a mut TextInput {
    let input = inputs.entry(id.to_string()).or_insert_with(|| {
        let mut t = TextInput::default();
        t.set(value);
        t
    });
    if input.string() != value {
        input.set(value);
    }
    input
}

/// BarDraw is what bar_lines' closures share in Go: the column being built, the line of the
/// focused stop, and which stop has the focus (None when the bar doesn't have the keys).
struct BarDraw {
    c: FormColumn<CloudColAct>,
    focus_line: i64,
    focus_stop: Option<CloudStop>,
}

impl BarDraw {
    /// on reports whether a stop has the focus, noting the line it is on.
    fn on(&mut self, kind: &str, i: i64) -> bool {
        let focused = self.focus_stop.as_ref().is_some_and(|s| s.kind == kind && s.i == i);
        if focused {
            self.focus_line = self.c.lines.len() as i64;
        }
        focused
    }

    /// button appends a stop's label to a row: style, or focus_style while it has the focus.
    fn button(&mut self, row: &mut String, label: &str, style: &str, focus_style: &str, kind: &str, i: i64) {
        let style = if self.on(kind, i) { focus_style } else { style };
        let stop = CloudStop { kind: kind.to_string(), i };
        let act: CloudColAct = Rc::new(move |v: &mut CloudViewer, _: i64| {
            v.focus = CloudFocus::CloudBar;
            v.bar_stop = stop.clone();
            v.bar_activate();
        });
        self.c.button(row, label, style, act);
    }

    fn field(&mut self, row: &mut String, t: &TextInput, placeholder: &str, fw: i64, kind: &str, i: i64) {
        let x = cell_width(&strip_sgr(row));
        let stop = CloudStop { kind: kind.to_string(), i };
        let act: CloudColAct = Rc::new(move |v: &mut CloudViewer, _: i64| {
            v.focus = CloudFocus::CloudBar;
            v.bar_stop = stop.clone();
        });
        self.c.hit(1, x, x + fw - 1, act);
        let focused = self.on(kind, i);
        row.push_str(&render_field(t, placeholder, focused, fw, SGR_UNDER));
    }

    /// trailing puts a button at the right end of a row.
    fn trailing(
        &mut self,
        row: &mut String,
        label: &str,
        style: &str,
        focus_style: &str,
        kind: &str,
        i: i64,
    ) {
        let gap = max(2, self.c.w - cell_width(&strip_sgr(row)) - cell_width(label) - 1);
        row.push_str(&" ".repeat(gap as usize));
        self.button(row, label, style, focus_style, kind, i);
    }
}
