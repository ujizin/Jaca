//! Port of logformat.go: the Copy format popup the log, network and cloud viewers open.

use std::collections::HashMap;

use crate::*;

/// FormatEditor is the app's Copy format sheet (LogCopyFormatSheet) as a popup: the presets, each
/// with what it produces for a sample line, the template and date format to edit by hand, a live
/// example, and Save. Nothing is saved until Save.
///
/// A viewer keeps it as `Option<FormatEditor>` (Go's `*formatEditor`, nil while closed).
#[derive(Default)]
pub struct FormatEditor {
    pub template: TextInput,
    pub date: TextInput,
    /// a preset's index, then the fields and buttons below
    pub focus: i64,

    // As last drawn: where the box is, and which focus a click on each of its spans sets.
    pub top: i64,
    pub left: i64,
    pub hits: Vec<EditorHit>,
}

// The focus stops after the presets.
pub const EDIT_TEMPLATE: i64 = 0;
pub const EDIT_DATE: i64 = 1;
pub const EDIT_SAVE: i64 = 2;
pub const EDIT_CANCEL: i64 = 3;
pub const EDIT_STOPS: i64 = 4;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EditorHit {
    /// the box row (0-based) and its columns (0-based, inclusive)
    pub row: i64,
    pub x0: i64,
    pub x1: i64,
    pub focus: i64,
}

pub fn new_format_editor(format: &LogCopyFormat) -> FormatEditor {
    let mut e = FormatEditor::default();
    e.set(format);
    // Starts on the preset in use, or on the template when the format is a custom one.
    e.focus = COPY_PRESETS.len() as i64 + EDIT_TEMPLATE;
    for (i, preset) in COPY_PRESETS.iter().enumerate() {
        if preset.format == *format {
            e.focus = i as i64;
        }
    }
    e
}

/// presets is the number of presets, as Go's len(copyPresets).
fn presets() -> i64 {
    COPY_PRESETS.len() as i64
}

/// EditorAction is what a key or click on the editor asks the viewer to do next.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EditorAction {
    #[default]
    EditorStay,
    EditorSave,
    EditorClose,
}

impl FormatEditor {
    pub fn set(&mut self, format: &LogCopyFormat) {
        self.template.set(&format.template);
        self.date.set(&format.date_format);
    }

    pub fn format(&self) -> LogCopyFormat {
        LogCopyFormat { template: self.template.string(), date_format: self.date.string() }
    }

    pub fn stops(&self) -> i64 {
        presets() + EDIT_STOPS
    }

    /// move_ steps the focus, wrapping at the ends.
    pub fn move_(&mut self, by: i64) {
        self.focus = (self.focus + by + self.stops()) % self.stops();
    }

    /// activate is Enter or a click on the focused stop: a preset becomes the format, a field
    /// hands the focus on, Save and Cancel end the edit.
    pub fn activate(&mut self) -> EditorAction {
        let at = self.focus - presets();
        if at < 0 {
            if let Some(preset) = usize::try_from(self.focus).ok().and_then(|i| COPY_PRESETS.get(i)) {
                self.set(&preset.format);
            }
        } else if at == EDIT_SAVE {
            return EditorAction::EditorSave;
        } else if at == EDIT_CANCEL {
            return EditorAction::EditorClose;
        } else {
            self.move_(1);
        }
        EditorAction::EditorStay
    }

    /// key: arrows and Tab move, Enter activates, Ctrl-S saves, Esc cancels; in a field, other
    /// keys edit it.
    pub fn key(&mut self, k: &[u8]) -> EditorAction {
        if (k.len() == 1 && k[0] == 0x13) || k == b"\x1b[115;9u" {
            // Ctrl-S, or ⌘S where the terminal passes it on
            return EditorAction::EditorSave;
        } else if is_esc(k) {
            return EditorAction::EditorClose;
        } else if is_arrow_up(k) || (k.len() == 3 && k[0] == 0x1b && k[1] == b'[' && k[2] == b'Z') {
            // Shift-Tab
            self.move_(-1);
        } else if is_arrow_down(k) || (k.len() == 1 && k[0] == b'\t') {
            self.move_(1);
        } else if is_enter(k) {
            return self.activate();
        } else if self.focus < presets() {
            if k.len() == 1 && k[0] == b' ' {
                return self.activate();
            }
        } else if self.focus == presets() + EDIT_TEMPLATE {
            self.template.handle(k);
        } else if self.focus == presets() + EDIT_DATE {
            self.date.handle(k);
        }
        EditorAction::EditorStay
    }

    /// click focuses and activates what was drawn at a screen cell (1-based); elsewhere it does
    /// nothing.
    pub fn click(&mut self, x: i64, y: i64) -> EditorAction {
        let (row, col) = (y - self.top, x - self.left);
        let hit = self.hits.iter().find(|h| h.row == row && col >= h.x0 && col <= h.x1).copied();
        if let Some(h) = hit {
            self.focus = h.focus;
            let at = h.focus - presets();
            if at == EDIT_TEMPLATE || at == EDIT_DATE {
                return EditorAction::EditorStay; // a field takes the focus and keeps it
            }
            return self.activate();
        }
        EditorAction::EditorStay
    }

    /// box_ draws the editor for a pane rows by cols and records where it sits, centered: the full
    /// layout where it fits, else a compact one, whose rows are cut from the bottom in a short
    /// pane.
    pub fn box_(&mut self, rows: i64, cols: i64) -> Vec<String> {
        if rows >= FULL_EDITOR_ROWS && cols >= 64 {
            return self.full_box(rows, cols);
        }
        self.compact_box(rows, cols)
    }

    /// full_box lays the editor out like the app's sheet: the presets in a bordered list, the two
    /// fields in boxes side by side under their labels, the tokens, the example in a box, and
    /// Save.
    pub fn full_box(&mut self, rows: i64, cols: i64) -> Vec<String> {
        const PAD: i64 = 2; // cells between the border and the content
        let w = cols.min(92);
        let inner = w - 2 - 2 * PAD;
        self.hits.clear();
        let rule = "─".repeat((w - 2).max(0) as usize);
        let mut box_: Vec<String> = vec![titled_border("Copy format", w)];
        let margin = " ".repeat(PAD as usize);
        let add = |box_: &mut Vec<String>, content: String| {
            box_.push(format!("│{margin}{content}{SGR_RESET}{margin}│"));
        };
        // hit marks columns x0..x1 of the content of the row about to be added.
        let hit = |hits: &mut Vec<EditorHit>, box_: &Vec<String>, x0: i64, x1: i64, focus: i64| {
            hits.push(EditorHit { row: box_.len() as i64, x0: x0 + 1 + PAD, x1: x1 + 1 + PAD, focus });
        };
        let blank = " ".repeat(inner.max(0) as usize);
        let current = self.format();
        let stop = |at: i64| presets() + at;
        let sgr_dim = SGR_DIM;
        let esc_close_len = ESC_CLOSE.len() as i64;

        // The close button at the top right, like Herdr's overlays; underlined while it has the focus.
        let mut close_style = "";
        if self.focus == stop(EDIT_CANCEL) {
            close_style = SGR_UNDER;
        }
        add(&mut box_, blank.clone());
        hit(&mut self.hits, &box_, inner - esc_close_len, inner - 1, stop(EDIT_CANCEL));
        add(
            &mut box_,
            format!(
                "{}{close_style}{}",
                " ".repeat((inner - esc_close_len).max(0) as usize),
                close_button(ESC_CLOSE)
            ),
        );

        // The presets, in a bordered list: a radio for the one in use, its name, what it produces.
        add(&mut box_, format!("{sgr_dim}{}", fit("PRESETS", inner)));
        let list_rule = "─".repeat((inner - 2).max(0) as usize);
        add(&mut box_, format!("{sgr_dim}╭{list_rule}╮"));
        let name_w = 30.min(inner / 2);
        let example_w = inner - 2 - 5 - name_w - 3;
        for (i, preset) in COPY_PRESETS.iter().enumerate() {
            let (mut radio, mut radio_style) = ("○", SGR_DIM.to_string());
            if preset.format == current {
                (radio, radio_style) = ("◉", SGR_GREEN.to_string());
            }
            let (name, example) =
                (fit(&preset.name, name_w), fit(&sanitize(&preset.format.render_sample()), example_w));
            let mut row =
                format!(" {radio_style}{radio}{SGR_RESET}   {name}  {sgr_dim}{example}{SGR_RESET} ");
            if self.focus == i as i64 {
                // the focused row is one reversed bar
                row = format!(
                    "{SGR_REV} {radio}   {SGR_BOLD}{name}{SGR_RESET}{SGR_REV}  {example} {SGR_RESET}"
                );
            }
            hit(&mut self.hits, &box_, 0, inner - 1, i as i64);
            add(&mut box_, format!("{sgr_dim}│{SGR_RESET}{row}{sgr_dim}│"));
        }
        add(&mut box_, format!("{sgr_dim}╰{list_rule}╯"));
        add(&mut box_, blank.clone());

        // The two fields side by side, each under its label.
        add(&mut box_, format!("{sgr_dim}{}", fit("CUSTOM", inner)));
        let date_w = 20.max((inner - 2) / 3);
        let template_w = inner - 2 - date_w;
        add(&mut box_, format!("{sgr_dim}{}  {}", fit("FORMAT", template_w), fit("DATE FORMAT", date_w)));
        let template = boxed_field(
            &self.template,
            &DEFAULT_COPY_FORMAT.template,
            self.focus == stop(EDIT_TEMPLATE),
            template_w,
            "",
        );
        let date = boxed_field(
            &self.date,
            &DEFAULT_COPY_FORMAT.date_format,
            self.focus == stop(EDIT_DATE),
            date_w,
            "",
        );
        for (t, d) in template.iter().zip(date.iter()) {
            hit(&mut self.hits, &box_, 0, template_w - 1, stop(EDIT_TEMPLATE));
            hit(&mut self.hits, &box_, template_w + 2, inner - 1, stop(EDIT_DATE));
            add(&mut box_, format!("{t}  {d}"));
        }
        let legend: Vec<String> = COPY_TOKENS.iter().map(|token| format!("{{{token}}}")).collect();
        add(&mut box_, format!("{}{}", *SGR_CYAN, fit(&legend.join("  "), inner)));

        add(&mut box_, format!("{sgr_dim}{}", fit("EXAMPLE", inner)));
        add(&mut box_, format!("{sgr_dim}╭{list_rule}╮"));
        add(
            &mut box_,
            format!(
                "{sgr_dim}│{SGR_RESET} {SGR_BOLD}{}{SGR_RESET} {sgr_dim}│",
                fit(&sanitize(&current.render_sample()), inner - 4)
            ),
        );
        add(&mut box_, format!("{sgr_dim}╰{list_rule}╯"));

        // Save, at the right.
        const SAVE: &str = "  Save  ";
        let mut save_style = format!("{}{SGR_UNDER}", *SGR_GREEN);
        if self.focus == stop(EDIT_SAVE) {
            save_style = badge_style(&COLOR_GREEN);
        }
        let save_len = SAVE.len() as i64;
        hit(&mut self.hits, &box_, inner - save_len, inner - 1, stop(EDIT_SAVE));
        add(&mut box_, format!("{}{save_style}{SAVE}", " ".repeat((inner - save_len).max(0) as usize)));
        box_.push(format!("╰{rule}╯"));
        (self.top, self.left) = (0.max((rows - box_.len() as i64) / 2) + 1, 0.max((cols - w) / 2) + 1);
        box_
    }

    /// compact_box is the editor for a pane too small for the full layout: one row per item.
    pub fn compact_box(&mut self, rows: i64, cols: i64) -> Vec<String> {
        const LABEL_W: i64 = 13;
        let w = cols.min(84);
        let inner = w - 4;
        if inner < 30 || rows < 5 {
            return Vec::new();
        }
        self.hits.clear();
        let rule = "─".repeat((w - 2) as usize);
        let mut box_: Vec<String> = vec![titled_border("Copy format", w)];
        let add = |box_: &mut Vec<String>, content: String| box_.push(format!("│ {content}{SGR_RESET} │"));
        let hit = |hits: &mut Vec<EditorHit>, box_: &Vec<String>, x0: i64, x1: i64, focus: i64| {
            hits.push(EditorHit { row: box_.len() as i64, x0: x0 + 2, x1: x1 + 2, focus });
        };
        let focus_now = self.focus;
        let button = |label: &str, focus: i64| -> String {
            if focus_now == focus {
                return format!("{SGR_BOLD}{SGR_REV} {label} {SGR_RESET}");
            }
            format!("{SGR_UNDER} {label} {SGR_RESET}")
        };
        let blank = " ".repeat(inner as usize);
        let current = self.format();
        let mut spare: Vec<i64> = Vec::new(); // rows a short pane drops first: the blank rows, then the EXAMPLE heading
        let add_blank = |box_: &mut Vec<String>, spare: &mut Vec<i64>| {
            spare.push(box_.len() as i64);
            box_.push(format!("│ {blank}{SGR_RESET} │"));
        };
        let esc_close_len = ESC_CLOSE.len() as i64;

        const SAVE: &str = "Save";
        let save_len = SAVE.len() as i64;
        let mut close_style = "";
        if self.focus == presets() + EDIT_CANCEL {
            close_style = SGR_UNDER;
        }
        hit(&mut self.hits, &box_, inner - esc_close_len, inner - 1, presets() + EDIT_CANCEL);
        add(
            &mut box_,
            format!(
                "{SGR_DIM}{}{SGR_RESET}{close_style}{}",
                fit("PRESETS", inner - esc_close_len),
                close_button(ESC_CLOSE)
            ),
        );
        let name_w = 30.min(inner / 2);
        for (i, preset) in COPY_PRESETS.iter().enumerate() {
            let mut radio = "○".to_string();
            if preset.format == current {
                radio = format!("{}◉{SGR_RESET}", *SGR_GREEN);
            }
            hit(&mut self.hits, &box_, 0, inner - 1, i as i64);
            add(
                &mut box_,
                format!(
                    "{}{radio} {} {SGR_DIM}{}",
                    row_marker(self.focus == i as i64),
                    fit(&preset.name, name_w),
                    fit(&sanitize(&preset.format.render_sample()), inner - name_w - 5)
                ),
            );
        }
        add_blank(&mut box_, &mut spare);
        add(&mut box_, format!("{SGR_DIM}{}", fit("CUSTOM", inner)));
        for (label, focus) in [("FORMAT", presets() + EDIT_TEMPLATE), ("DATE FORMAT", presets() + EDIT_DATE)]
        {
            let (t, placeholder) = if focus == presets() + EDIT_TEMPLATE {
                (&self.template, &DEFAULT_COPY_FORMAT.template)
            } else {
                (&self.date, &DEFAULT_COPY_FORMAT.date_format)
            };
            hit(&mut self.hits, &box_, 0, inner - 1, focus);
            add(
                &mut box_,
                format!(
                    "{SGR_DIM}{}{SGR_RESET}{}",
                    fit(label, LABEL_W),
                    render_field(t, placeholder, self.focus == focus, inner - LABEL_W, SGR_UNDER)
                ),
            );
        }
        let legend: Vec<String> = COPY_TOKENS.iter().map(|token| format!("{{{token}}}")).collect();
        add(&mut box_, format!("{}{}", *SGR_CYAN, fit(&legend.join(" "), inner)));
        add_blank(&mut box_, &mut spare);
        let example = box_.len() as i64;
        add(&mut box_, format!("{SGR_DIM}{}", fit("EXAMPLE", inner)));
        add(&mut box_, fit(&sanitize(&current.render_sample()), inner));
        add_blank(&mut box_, &mut spare);
        hit(&mut self.hits, &box_, inner - save_len - 2, inner - 1, presets() + EDIT_SAVE);
        add(
            &mut box_,
            format!("{}{}", " ".repeat((inner - save_len - 2) as usize), button(SAVE, presets() + EDIT_SAVE)),
        );
        box_.push(format!("╰{rule}╯"));
        // Too tall: the blank rows go first, then the EXAMPLE heading, then the rows above Save.
        // The click targets move with their rows.
        let over = box_.len() as i64 - rows;
        if over > 0 {
            let mut drop: HashMap<i64, bool> = HashMap::new();
            spare.push(example);
            for row in spare {
                if (drop.len() as i64) < over {
                    drop.insert(row, true);
                }
            }
            let hits = std::mem::take(&mut self.hits);
            (box_, self.hits) = drop_editor_rows(box_, hits, &drop);
        }
        let over = box_.len() as i64 - rows;
        if over > 0 {
            let keep = box_.len() as i64 - 2; // Save and the bottom border
            let mut drop: HashMap<i64, bool> = HashMap::new();
            for row in 1.max(keep - over)..keep {
                drop.insert(row, true);
            }
            let hits = std::mem::take(&mut self.hits);
            (box_, self.hits) = drop_editor_rows(box_, hits, &drop);
        }
        (self.top, self.left) = (0.max((rows - box_.len() as i64) / 2) + 1, 0.max((cols - w) / 2) + 1);
        box_
    }
}

/// FULL_EDITOR_ROWS is the height of the full layout.
pub const FULL_EDITOR_ROWS: i64 = 25;

/// drop_editor_rows takes the rows in drop out of box_, with their click targets; the targets
/// below them move up.
pub fn drop_editor_rows(
    box_: Vec<String>,
    hits: Vec<EditorHit>,
    drop: &HashMap<i64, bool>,
) -> (Vec<String>, Vec<EditorHit>) {
    let dropped = |i: i64| drop.get(&i).copied().unwrap_or(false);
    let mut moved: Vec<i64> = vec![0; box_.len()]; // a row's index once the dropped rows are gone
    let n = box_.len() as i64;
    let mut kept: Vec<String> = Vec::with_capacity(box_.len());
    for (i, row) in box_.into_iter().enumerate() {
        moved[i] = kept.len() as i64;
        if !dropped(i as i64) {
            kept.push(row);
        }
    }
    let mut kept_hits: Vec<EditorHit> = Vec::new();
    for mut h in hits {
        if h.row >= 0 && h.row < n && !dropped(h.row) {
            h.row = moved[h.row as usize];
            kept_hits.push(h);
        }
    }
    (kept, kept_hits)
}
