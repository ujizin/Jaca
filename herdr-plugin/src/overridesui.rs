//! Port of overridesui.go: the network viewer's override popups (the rule list, a group's popup
//! and the rule editor) and the popup widgets other panes share (PopupBox, BoxHit, FormColumn,
//! cut_popup, wrap_words).

#![allow(clippy::type_complexity)]

use std::cmp::{max, min};
use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::rc::Rc;

use serde_json::{Value, json};

use crate::*;

/// OverridesUi is the network viewer's two override popups: the rule list (the app's
/// OverridesPopover) and the rule editor (OverrideEditorSheet).
#[derive(Default)]
pub struct OverridesUi {
    pub selected: i64,
    /// list popup: the first rule drawn, kept so the list stays where it was scrolled
    pub start: i64,
    pub menu: Option<PopupMenu<Rc<dyn Fn(&mut NetViewer)>>>,
    pub draft: Option<RuleDraft>,
    /// the editor was opened from the list popup, which it goes back to
    pub from_list: bool,
    /// list popup: box row -> the list row (ov_rows) drawn on it
    pub rule_rows: HashMap<i64, i64>,
    /// list popup: the box row the selected list row starts on, as last drawn
    pub sel_row: i64,
    /// the pane is too small to draw the popup: only Esc acts on it
    pub hidden: bool,

    /// list popup: the ids of the open group popups, the top level first; empty for the list of
    /// everything
    pub groups: Vec<String>,
    /// list popup: the group whose name is being typed
    pub rename: Option<GroupRename>,
    /// list popup: where the last export went, or why an import or export failed
    pub file_note: String,
    /// file_note is a failure
    pub file_error: bool,

    // The open popup as last drawn: where it sits and what a click on each span does.
    /// 0-based
    pub top: i64,
    /// 0-based
    pub left: i64,
    pub hits: Vec<BoxHit<Rc<dyn Fn(&mut NetViewer, i64)>>>,
}

/// BoxHit is a clickable span of a popup: a row and columns of the box, 0-based.
///
/// `A` is the owner's action: usually `Rc<dyn Fn(&mut Owner, i64)>`, called with the column
/// inside the span (Go's `func(col int)`).
#[derive(Clone)]
pub struct BoxHit<A> {
    pub row: i64,
    pub x0: i64,
    pub x1: i64,
    pub act: A,
    /// what dragging onto it with the button held does; None for nothing
    pub drag: Option<A>,
}

/// cut_popup fits a closed popup box into rows: one too tall loses the rows above its last row
/// and border, and the spans on them. The spans under the cut move up with their rows. moved maps
/// a row of the uncut box to its row in the cut one, and reports None for a row that was cut.
pub fn cut_popup<A>(
    box_: Vec<String>,
    hits: Vec<BoxHit<A>>,
    rows: i64,
) -> (Vec<String>, Vec<BoxHit<A>>, Box<dyn Fn(i64) -> Option<i64>>) {
    let over = box_.len() as i64 - rows;
    if over <= 0 {
        return (box_, hits, Box::new(Some));
    }
    let keep = box_.len() as i64 - 2;
    let from = max(1, keep - over);
    let moved = move |row: i64| -> Option<i64> {
        if row < from {
            return Some(row);
        }
        if row >= keep {
            return Some(row - (keep - from));
        }
        None
    };
    let cut: Vec<String> =
        box_.iter().take(from as usize).chain(box_.iter().skip(max(keep, 0) as usize)).cloned().collect();
    let mut kept = Vec::new();
    for mut h in hits {
        if let Some(at) = moved(h.row) {
            h.row = at;
            kept.push(h);
        }
    }
    (cut, kept, Box::new(moved))
}

/// PopupBox builds a popup row by row inside a border, recording clickable spans.
#[derive(Clone)]
pub struct PopupBox<A> {
    pub w: i64,
    pub inner: i64,
    pub rows: Vec<String>,
    pub hits: Vec<BoxHit<A>>,
}

// Go builds `&popupBox{w: …, inner: …, rows: …}` with the other fields at zero; this is that zero
// for any action type.
impl<A> Default for PopupBox<A> {
    fn default() -> Self {
        PopupBox { w: 0, inner: 0, rows: Vec::new(), hits: Vec::new() }
    }
}

pub fn new_popup_box<A>(title: &str, w: i64) -> PopupBox<A> {
    PopupBox { w, inner: w - 4, rows: vec![titled_border(title, w)], hits: Vec::new() }
}

impl<A> PopupBox<A> {
    /// add appends a content row, filled out to the box's inner width.
    pub fn add(&mut self, content: &str) {
        self.rows.push(format!("│ {}{SGR_RESET} │", pad_styled(content, self.inner)));
    }

    /// hit makes columns x0..x1 of the next row's content clickable.
    pub fn hit(&mut self, x0: i64, x1: i64, act: A) {
        self.hits.push(BoxHit { row: self.rows.len() as i64, x0: x0 + 2, x1: x1 + 2, act, drag: None });
    }

    /// button appends text to a row being built and makes it clickable; it returns the row so far.
    /// Go's `act func()`: the caller passes an A that ignores the column.
    pub fn button(&mut self, row: &mut String, label: &str, style: &str, act: A) {
        let x = cell_width(&strip_sgr(row));
        self.hit(x, x + cell_width(&strip_sgr(label)) - 1, act);
        row.push_str(style);
        row.push_str(label);
        row.push_str(SGR_RESET);
    }

    /// button_rows adds a footer of buttons, wrapping a button that doesn't fit onto another row.
    pub fn button_rows(&mut self, buttons: Vec<FooterButton<A>>) {
        let mut row = String::new();
        for btn in buttons {
            if !row.is_empty() {
                if cell_width(&strip_sgr(&row)) + btn.gap.len() as i64 + cell_width(&btn.label) > self.inner {
                    self.add(&row);
                    row = String::new();
                } else {
                    row.push_str(&btn.gap);
                }
            }
            self.button(&mut row, &btn.label, &btn.style, btn.act);
        }
        self.add(&row);
    }

    pub fn close(&self) -> Vec<String> {
        let mut rows = self.rows.clone();
        rows.push(format!("╰{}╯", "─".repeat(max(0, self.w - 2) as usize)));
        rows
    }

    /// close_row is a popup's first row: the close button at the right, under a blank row.
    /// Go's `act func()`: the caller passes an A that ignores the column.
    pub fn close_row(&mut self, act: A) {
        self.add("");
        let esc = ESC_CLOSE.len() as i64;
        self.hit(self.inner - esc, self.inner - 1, act);
        self.add(&(" ".repeat(max(0, self.inner - esc) as usize) + &close_button(ESC_CLOSE)));
    }
}

/// FooterButton is one button of a popup's footer, after gap from the button before it.
#[derive(Clone)]
pub struct FooterButton<A> {
    pub gap: String,
    pub label: String,
    pub style: String,
    /// Go's `func()`: an A that ignores the column.
    pub act: A,
}

// act builds a NetViewer popup action from a Go `func()` (it ignores the column).
fn act(f: impl Fn(&mut NetViewer) + 'static) -> Rc<dyn Fn(&mut NetViewer, i64)> {
    Rc::new(move |v: &mut NetViewer, _col: i64| f(v))
}

// menu_act builds a menu item's action.
fn menu_act(f: impl Fn(&mut NetViewer) + 'static) -> Rc<dyn Fn(&mut NetViewer)> {
    Rc::new(f)
}

// item is Go's `menuItem{label, act}`.
fn item(label: &str, act: Option<Rc<dyn Fn(&mut NetViewer)>>) -> MenuItem<Rc<dyn Fn(&mut NetViewer)>> {
    MenuItem { label: label.to_string(), act }
}

// footer is Go's `footerButton{gap, label, style, act}`.
fn footer(
    gap: &str,
    label: &str,
    style: &str,
    act: Rc<dyn Fn(&mut NetViewer, i64)>,
) -> FooterButton<Rc<dyn Fn(&mut NetViewer, i64)>> {
    FooterButton { gap: gap.to_string(), label: label.to_string(), style: style.to_string(), act }
}

// value is a param that is a struct (a group, a rule), as Go's map[string]any holds it.
fn value<T: serde::Serialize>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

// index is i as an index into a list of n, None when it is out of range.
fn index(i: i64, n: usize) -> Option<usize> {
    usize::try_from(i).ok().filter(|&i| i < n)
}

impl NetViewer {
    pub fn open_overrides_list(&mut self) {
        self.focus = NetFocus::NetOverrides;
        self.ovui.menu = None;
        self.ovui.rename = None;
        self.ovui.selected = clamp_index(self.ovui.selected, self.ov_rows().len() as i64);
    }

    pub fn close_overrides(&mut self) {
        self.focus = NetFocus::NetList;
        self.ovui.menu = None;
        self.ovui.draft = None;
        self.ovui.rename = None;
        self.ovui.groups = Vec::new();
        self.ovui.file_note = String::new();
        self.ovui.file_error = false;
    }

    /// open_group_id is the id of the group whose popup is on top, "" for the list of everything.
    pub fn open_group_id(&self) -> String {
        self.ovui.groups.last().cloned().unwrap_or_default()
    }

    /// open_group shows a group in its own popup, over the popup it was opened from: the groups
    /// inside it, its rules, its switch and its actions, under its path.
    pub fn open_group(&mut self, id: &str) {
        let ui = &mut self.ovui;
        ui.groups.push(id.to_string());
        ui.menu = None;
        ui.rename = None;
        ui.selected = 0;
        ui.start = 0;
    }

    /// close_group goes back from a group's popup to the popup under it (the group it is in, or
    /// the list of everything), with the group selected.
    pub fn close_group(&mut self) {
        let id = self.open_group_id();
        if id.is_empty() {
            return;
        }
        let ui = &mut self.ovui;
        ui.groups.pop();
        ui.menu = None;
        ui.rename = None;
        ui.start = 0;
        let s = self.overrides.clone();
        self.select_id(&s, &id);
    }

    /// open_group_of is the group whose popup is on top. The stack follows the group's place in
    /// the tree, so Esc goes to the group it is in now. When the group is gone (deleted
    /// elsewhere), the popups go back to the deepest group that still exists, or to the list of
    /// everything.
    pub fn open_group_of(&mut self) -> Option<OverrideGroup> {
        // Go calls itself once the stack is cut back; this loop is that recursion.
        loop {
            let id = self.open_group_id();
            if id.is_empty() {
                return None;
            }
            if let Some(g) = self.overrides.group(&id) {
                self.ovui.groups = self.overrides.group_chain(&id);
                return Some(g);
            }
            if let Some(r) = &self.ovui.rename
                && r.group.id == id
            {
                return Some(r.group.clone()); // just created: the daemon doesn't list it yet
            }
            self.ovui.rename = None;
            while !self.ovui.groups.is_empty() {
                self.ovui.groups.pop();
                if self.overrides.group(&self.open_group_id()).is_some() {
                    break;
                }
            }
            self.ovui.start = 0;
            self.ovui.selected = clamp_index(self.ovui.selected, self.ov_rows().len() as i64);
        }
    }
}

/// OverrideRow is one row of the list popup: a group, or a rule.
#[derive(Clone, Debug, Default)]
pub struct OverrideRow {
    /// a group row; None for a rule row
    pub group: Option<OverrideGroup>,
    /// a group row: how many rules it holds itself
    pub count: i64,
    /// a group row: how many groups are directly inside it
    pub groups: i64,
    /// a rule row: its index in Rules
    pub rule: i64,
}

/// GroupRename is a group whose name is being typed in the list popup.
#[derive(Default)]
pub struct GroupRename {
    /// as it was, or as just created
    pub group: OverrideGroup,
    pub name: TextInput,
}

/// override_rows is the list popup's rows: the groups directly in the open group (each with its
/// contents in its own popup), then the open group's own rules. With no group open, these are the
/// top-level groups and the rules in no group. pending is a group just created that the state
/// doesn't list yet; it is shown after its siblings, where the daemon puts it. With no groups (an
/// old daemon) this is the rules as they come.
pub fn override_rows(s: &OverridesState, open: &str, pending: Option<&OverrideGroup>) -> Vec<OverrideRow> {
    let with_pending;
    let s = match pending {
        Some(p) if s.group(&p.id).is_none() => {
            let mut next = s.clone();
            next.groups.push(p.clone());
            with_pending = next;
            &with_pending
        }
        _ => s,
    };
    let mut rows = Vec::new();
    for g in s.child_groups(open) {
        let count = s.group_rule_count(&g.id);
        let groups = s.child_groups(&g.id).len() as i64;
        rows.push(OverrideRow { group: Some(g), count, groups, rule: -1 });
    }
    for (i, r) in s.rules.iter().enumerate() {
        if s.group_of(r) == open {
            rows.push(OverrideRow { rule: i as i64, ..Default::default() });
        }
    }
    rows
}

impl NetViewer {
    /// ov_rows is the list popup's rows as the popup stands.
    pub fn ov_rows(&self) -> Vec<OverrideRow> {
        self.rows_of(&self.overrides)
    }

    pub fn rows_of(&self, s: &OverridesState) -> Vec<OverrideRow> {
        let pending = self.ovui.rename.as_ref().map(|r| &r.group);
        override_rows(s, &self.open_group_id(), pending)
    }

    /// select_id selects the row of a group or rule in the list as it will stand in s, the state
    /// an action is expected to bring. The selection stays put when s doesn't show it.
    pub fn select_id(&mut self, s: &OverridesState, id: &str) {
        for (i, row) in self.rows_of(s).iter().enumerate() {
            let hit = match &row.group {
                Some(g) => g.id == id,
                None => {
                    index(row.rule, s.rules.len()).and_then(|r| s.rules.get(r)).is_some_and(|r| r.id == id)
                }
            };
            if hit {
                self.ovui.selected = i as i64;
                return;
            }
        }
    }

    /// rule_call sends an override change. The new state comes back on overrides.state.
    /// params is Go's `map[string]any`: a JSON object (`serde_json::json!({...})`).
    pub fn rule_call(&mut self, method: &str, params: serde_json::Value) {
        self.err = String::new();
        let c = self.p.client();
        let me = self.me.clone();
        let method = method.to_string();
        self.p.go(
            move || c.call::<Ignore>(&method, params).err().map(|e| e.to_string()),
            move |err| {
                if let Some(err) = err {
                    with_mut(&me, |v| v.err = err);
                }
            },
        );
    }

    /// blocked_reason is why a rule can't run on this capture ("not here"), "" when it can or
    /// when that isn't known yet (OverridesPopover.blockedReason).
    pub fn blocked_reason(&self, r: &OverrideRule) -> String {
        if !self.overrides.rule_applies(r) || !self.state.has_running_source {
            return String::new();
        }
        skip_reason(r, self.transport(), self.state.intercept_capabilities, true)
    }

    /// overrides_status is the popup's status line and its tint (OverridesPopover's status line).
    pub fn overrides_status(&self) -> (String, String) {
        let arming = self.arming();
        if arming.state == "active" {
            let mut hosts = "No hosts routed".to_string();
            let n = arming.hosts.len();
            if n > 0 {
                let mut sorted = arming.hosts.clone();
                sorted.sort();
                let plural = if n == 1 { "" } else { "s" };
                hosts = format!("Diverting {n} host{plural}: {}", sorted.join(", "));
            }
            return (hosts + " · " + &self.transport().port_label(arming.port), SGR_DIM.to_string());
        }
        if arming.state == "failed" {
            return ("Overrides inactive  ".to_string() + &arming.message, SGR_RED.to_string());
        }
        if !arming.blocked_message().is_empty() {
            return (arming.blocked_message(), SGR_YELLOW.to_string());
        }
        if self.overrides.rules.is_empty() {
            return (String::new(), String::new());
        }
        ("Start capture to apply these overrides.".to_string(), SGR_DIM.to_string())
    }

    /// has_overrides is whether there is a group or a rule to export.
    pub fn has_overrides(&self) -> bool {
        !self.overrides.rules.is_empty() || !self.overrides.groups.is_empty()
    }

    /// new_override opens the editor on a blank rule for the host being looked at.
    pub fn new_override(&mut self) {
        let mut host = String::new();
        if let Some(t) = self.selected() {
            host = t.host;
        } else if let Some(t) = self.txns.last() {
            host = t.host.clone();
        }
        let mut rule = blank_rule(&host);
        if let Some(g) = self.open_group_of() {
            rule.group_id = g.id; // made from a group's popup: it goes in that group
        }
        self.open_editor(rule, true, "");
    }

    /// open_list_menu opens the menu of a row of the list popup at a cell.
    pub fn open_list_menu(&mut self, row: i64, x: i64, y: i64) {
        let rows = self.ov_rows();
        let Some(r) = index(row, rows.len()).and_then(|i| rows.get(i)) else { return };
        if let Some(g) = &r.group {
            self.open_group_menu(g.clone(), x, y);
            return;
        }
        self.open_rule_menu(r.rule, x, y);
    }

    /// rule_menu is the app's rule row menu.
    pub fn open_rule_menu(&mut self, i: i64, x: i64, y: i64) {
        let Some(rule) =
            index(i, self.overrides.rules.len()).and_then(|i| self.overrides.rules.get(i)).cloned()
        else {
            return;
        };
        let r = rule.clone();
        let mut items =
            vec![item("Edit override…", Some(menu_act(move |v| v.open_editor(r.clone(), false, ""))))];
        if self.can_move_rule(i, -1) {
            let r = rule.clone();
            items.push(item("Move up", Some(menu_act(move |v| v.move_rule(&r, -1)))));
        }
        if self.can_move_rule(i, 1) {
            let r = rule.clone();
            items.push(item("Move down", Some(menu_act(move |v| v.move_rule(&r, 1)))));
        }
        if self.group_targets(&rule) > 0 {
            let r = rule.clone();
            items.push(item("Move to group", Some(menu_act(move |v| v.open_group_picker(r.clone(), x, y)))));
        }
        let (dup, del) = (rule.id.clone(), rule.id.clone());
        items.push(MenuItem::default());
        items.push(item(
            "Duplicate",
            Some(menu_act(move |v| v.rule_call("overrides.duplicate", json!({"id": dup})))),
        ));
        items.push(item(
            "Delete",
            Some(menu_act(move |v| v.rule_call("overrides.remove", json!({"id": del})))),
        ));
        self.ovui.menu = Some(PopupMenu { x, y, items, ..Default::default() });
    }

    /// open_group_menu is a group row's menu.
    pub fn open_group_menu(&mut self, g: OverrideGroup, x: i64, y: i64) {
        let rg = g.clone();
        let mut items = vec![item("Rename group", Some(menu_act(move |v| v.start_rename(rg.clone()))))];
        if self.can_move_group(&g.id, -1) {
            let id = g.id.clone();
            items.push(item("Move up", Some(menu_act(move |v| v.move_group(&id, -1)))));
        }
        if self.can_move_group(&g.id, 1) {
            let id = g.id.clone();
            items.push(item("Move down", Some(menu_act(move |v| v.move_group(&id, 1)))));
        }
        if !self.group_parent_targets(&g.id).is_empty() || !self.overrides.parent_of(&g.id).is_empty() {
            let mg = g.clone();
            items.push(item(
                "Move to group",
                Some(menu_act(move |v| v.open_group_parent_picker(mg.clone(), x, y))),
            ));
        }
        items.push(MenuItem::default());
        let dg = g.clone();
        items.push(item("Delete group", Some(menu_act(move |v| v.confirm_remove_group(dg.clone(), x, y)))));
        self.ovui.menu = Some(PopupMenu { x, y, items, ..Default::default() });
    }

    /// can_move_rule is whether a rule has a neighbour in its own section to swap with: the
    /// daemon doesn't move a rule across a group's edge.
    pub fn can_move_rule(&self, i: i64, offset: i64) -> bool {
        let rules = &self.overrides.rules;
        let (Some(a), Some(b)) = (index(i, rules.len()), index(i + offset, rules.len())) else {
            return false;
        };
        match (rules.get(a), rules.get(b)) {
            (Some(a), Some(b)) => self.overrides.group_of(a) == self.overrides.group_of(b),
            _ => false,
        }
    }

    pub fn move_rule(&mut self, rule: &OverrideRule, offset: i64) {
        self.rule_call("overrides.move", json!({"id": rule.id, "offset": offset}));
        self.ovui.selected = clamp_index(self.ovui.selected + offset, self.ov_rows().len() as i64);
    }

    pub fn toggle_rule(&mut self, i: i64) {
        if let Some(r) = index(i, self.overrides.rules.len()).and_then(|i| self.overrides.rules.get(i))
            && self.overrides.master_enabled
        {
            let params = json!({"id": r.id, "enabled": !r.enabled});
            self.rule_call("overrides.setEnabled", params);
        }
    }

    pub fn toggle_master(&mut self) {
        self.rule_call("overrides.setMaster", json!({"enabled": !self.overrides.master_enabled}));
    }

    /// toggle_row switches a row's group or rule on or off.
    pub fn toggle_row(&mut self, row: &OverrideRow) {
        if let Some(g) = &row.group {
            self.toggle_group(g.clone());
            return;
        }
        self.toggle_rule(row.rule);
    }

    /// toggle_group switches a group, and with it all of its rules, on or off.
    pub fn toggle_group(&mut self, g: OverrideGroup) {
        if self.overrides.master_enabled {
            let mut g = g;
            g.enabled = !g.enabled;
            self.rule_call("overrides.saveGroup", json!({"group": value(&g)}));
        }
    }

    /// new_group creates a group after the other groups of the open popup (inside the open group,
    /// or at the top level), selects it and starts renaming it.
    pub fn new_group(&mut self) {
        let mut g = new_override_group("Untitled group");
        g.parent_id = self.open_group_id();
        self.rule_call("overrides.saveGroup", json!({"group": value(&g)}));
        let id = g.id.clone();
        self.start_rename(g);
        let s = self.overrides.clone();
        self.select_id(&s, &id);
    }

    /// start_rename puts a group's name in an input on its row.
    pub fn start_rename(&mut self, g: OverrideGroup) {
        let mut r = GroupRename { group: g, name: TextInput::default() };
        r.name.set(&r.group.name);
        self.ovui.menu = None;
        self.ovui.rename = Some(r);
    }

    /// commit_rename saves the typed name and ends renaming.
    pub fn commit_rename(&mut self) {
        let Some(r) = self.ovui.rename.take() else { return };
        let mut g = r.group;
        if let Some(current) = self.overrides.group(&g.id) {
            g = current; // a switch flipped meanwhile is kept
        }
        g.name = r.name.string().trim().to_string();
        self.rule_call("overrides.saveGroup", json!({"group": value(&g)}));
    }

    /// rename_key handles a key while a group's name is being typed: Enter saves it, Esc keeps
    /// the name it had.
    pub fn rename_key(&mut self, k: &[u8]) {
        if is_esc(k) {
            self.ovui.rename = None;
        } else if is_enter(k) {
            self.commit_rename();
        } else if let Some(r) = self.ovui.rename.as_mut() {
            r.name.handle(k);
        }
    }

    /// confirm_remove_group deletes a group. A group with rules or groups in it asks first, in a
    /// menu at a cell, because the daemon deletes them with it.
    pub fn confirm_remove_group(&mut self, g: OverrideGroup, x: i64, y: i64) {
        if self.overrides.group_rule_count(&g.id) == 0 && self.overrides.child_groups(&g.id).is_empty() {
            self.remove_group(&g.id);
            return;
        }
        let id = g.id.clone();
        let mut menu = PopupMenu {
            x,
            y,
            items: vec![
                item(&("Delete “".to_string() + &sanitize(&g.display_name()) + "”?"), None),
                item("This also deletes the overrides and groups inside it.", None),
                MenuItem::default(),
                item("Delete group", Some(menu_act(move |v| v.remove_group(&id)))),
                item("Cancel", Some(menu_act(|_| {}))),
            ],
            ..Default::default()
        };
        menu.move_(1); // off the headings, onto Delete group
        self.ovui.menu = Some(menu);
    }

    /// remove_group deletes a group, the groups inside it and all their rules. An open popup of
    /// any of them closes, back to the popup the group is listed in.
    pub fn remove_group(&mut self, id: &str) {
        self.rule_call("overrides.removeGroup", json!({"id": id}));
        if let Some(i) = self.ovui.groups.iter().position(|open| open == id) {
            self.ovui.groups.truncate(i + 1);
            self.close_group();
        }
        self.ovui.selected = clamp_index(self.ovui.selected, self.ov_rows().len() as i64 - 1);
    }

    /// sibling_index is a group's place among the groups in the same group, and those siblings.
    pub fn sibling_index(&self, id: &str) -> (i64, Vec<OverrideGroup>) {
        let siblings = self.overrides.child_groups(&self.overrides.parent_of(id));
        for (i, g) in siblings.iter().enumerate() {
            if g.id == id {
                return (i as i64, siblings);
            }
        }
        (-1, siblings)
    }

    /// can_move_group is whether a group has a sibling to swap with that way: the daemon moves a
    /// group only among the groups in the same group.
    pub fn can_move_group(&self, id: &str, offset: i64) -> bool {
        let (i, siblings) = self.sibling_index(id);
        i >= 0 && i + offset >= 0 && i + offset < siblings.len() as i64
    }

    /// move_group moves a group up or down among its siblings, and the selection with it.
    pub fn move_group(&mut self, id: &str, offset: i64) {
        self.rule_call("overrides.moveGroup", json!({"id": id, "offset": offset}));
        let (i, siblings) = self.sibling_index(id);
        let Some(other) =
            (if i < 0 { None } else { index(i + offset, siblings.len()) }).and_then(|j| siblings.get(j))
        else {
            return;
        };
        // Swapping the two siblings in the list swaps them among their siblings, which is all the
        // rows look at.
        let other = other.id.clone();
        let mut next = self.overrides.clone();
        let (mut a, mut b) = (None, None);
        for (k, g) in next.groups.iter().enumerate() {
            if g.id == id {
                a = Some(k);
            } else if g.id == other {
                b = Some(k);
            }
        }
        if let (Some(a), Some(b)) = (a, b) {
            next.groups.swap(a, b);
        }
        self.select_id(&next, id);
    }

    /// group_parent_targets is the groups a group can move into: every group but itself, the
    /// groups inside it, and the group it is in now.
    pub fn group_parent_targets(&self, id: &str) -> Vec<OverrideGroup> {
        let s = &self.overrides;
        let mut skip = s.descendants(id);
        skip.insert(id.to_string(), true);
        let parent = s.parent_of(id);
        if !parent.is_empty() {
            skip.insert(parent, true);
        }
        s.groups.iter().filter(|g| !skip.get(&g.id).copied().unwrap_or(false)).cloned().collect()
    }

    /// open_group_parent_picker lists where a group can go, under a heading: the groups it can
    /// move into, by path, and Top level when it is in a group.
    pub fn open_group_parent_picker(&mut self, g: OverrideGroup, x: i64, y: i64) {
        let targets = self.group_parent_targets(&g.id);
        let in_group = !self.overrides.parent_of(&g.id).is_empty();
        if targets.is_empty() && !in_group {
            return;
        }
        let mut items = vec![item("Move to group", None)];
        for t in targets {
            let id = t.id.clone();
            let mg = g.clone();
            items.push(item(
                &sanitize(&self.overrides.group_path(&id)),
                Some(menu_act(move |v| v.set_group_parent(&mg, &id))),
            ));
        }
        if in_group {
            let mg = g.clone();
            items.push(MenuItem::default());
            items.push(item("Top level", Some(menu_act(move |v| v.set_group_parent(&mg, "")))));
        }
        let mut menu = PopupMenu { x, y, items, ..Default::default() };
        menu.move_(1); // off the heading, onto the first place
        self.ovui.menu = Some(menu);
    }

    /// set_group_parent moves a group, with everything in it, to the end of another group's
    /// groups, or of the top-level groups for "". The selection follows it when it stays in this
    /// popup.
    pub fn set_group_parent(&mut self, g: &OverrideGroup, parent: &str) {
        let mut params = serde_json::Map::new();
        params.insert("id".to_string(), Value::from(g.id.clone()));
        if !parent.is_empty() {
            params.insert("parent".to_string(), Value::from(parent));
        }
        self.rule_call("overrides.setGroupParent", Value::Object(params));
        let mut next = self.overrides.clone();
        next.groups = Vec::new();
        let mut moved: Vec<OverrideGroup> = Vec::new();
        let inside = self.overrides.descendants(&g.id);
        for other in &self.overrides.groups {
            let mut other = other.clone();
            if other.id == g.id {
                other.parent_id = parent.to_string();
                moved.insert(0, other);
            } else if inside.get(&other.id).copied().unwrap_or(false) {
                moved.push(other);
            } else {
                next.groups.push(other);
            }
        }
        next.groups.extend(moved);
        let before = self.ov_rows().len() as i64;
        self.select_id(&next, &g.id);
        if (override_rows(&next, &self.open_group_id(), None).len() as i64) < before {
            self.ovui.selected = clamp_index(self.ovui.selected, before - 1); // it left this popup
        }
    }

    /// group_targets is how many places the picker offers a rule: the groups it isn't in, and No
    /// group when it is in one, which comes to one per group. None from a daemon that has no
    /// groups.
    pub fn group_targets(&self, _r: &OverrideRule) -> i64 {
        if !self.overrides.has_groups {
            return 0;
        }
        self.overrides.groups.len() as i64
    }

    /// open_group_picker lists where a rule can go, under a heading: every other group, by path,
    /// and No group.
    pub fn open_group_picker(&mut self, r: OverrideRule, x: i64, y: i64) {
        if self.group_targets(&r) == 0 {
            return;
        }
        let current = self.overrides.group_of(&r);
        let mut items = vec![item("Move to group", None)];
        for g in &self.overrides.groups {
            if g.id != current {
                let id = g.id.clone();
                let mr = r.clone();
                items.push(item(
                    &sanitize(&self.overrides.group_path(&id)),
                    Some(menu_act(move |v| v.set_group(mr.clone(), &id))),
                ));
            }
        }
        if !current.is_empty() {
            let mr = r.clone();
            items.push(MenuItem::default());
            items.push(item("No group", Some(menu_act(move |v| v.set_group(mr.clone(), "")))));
        }
        let mut menu = PopupMenu { x, y, items, ..Default::default() };
        menu.move_(1); // off the heading, onto the first place
        self.ovui.menu = Some(menu);
    }

    /// set_group puts a rule at the end of a group, or of the rules in none for "", and keeps it
    /// selected where it lands.
    pub fn set_group(&mut self, r: OverrideRule, group_id: &str) {
        let mut params = serde_json::Map::new();
        params.insert("id".to_string(), Value::from(r.id.clone()));
        if !group_id.is_empty() {
            params.insert("group".to_string(), Value::from(group_id));
        }
        self.rule_call("overrides.setGroup", Value::Object(params));
        let mut next = self.overrides.clone();
        next.rules = self.overrides.rules.iter().filter(|other| other.id != r.id).cloned().collect();
        let mut r = r;
        r.group_id = group_id.to_string();
        let id = r.id.clone();
        next.rules.push(r);
        self.select_id(&next, &id);
    }
}

/// show_log reveals Jaca's log in Finder, as the popup's link does.
pub fn show_log() {
    std::thread::spawn(|| {
        let _ = Command::new("sh")
            .args(["-c", r#"open -R "$HOME/.jaca/logs/jaca.log""#])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    });
}

impl NetViewer {
    /// takes_shift_enter: Shift+Enter toggles the selected rule in the list popup; elsewhere it
    /// is Enter. (The Screen impl for NetViewer forwards its `takes_shift_enter` here.)
    pub fn takes_shift_enter(&self) -> bool {
        self.focus == NetFocus::NetOverrides
            && !self.ovui.hidden
            && self.ovui.menu.is_none()
            && self.ovui.rename.is_none()
    }

    /// overrides_key handles a key in whichever override popup is open.
    pub fn overrides_key(&mut self, k: &[u8]) {
        if self.ovui.hidden {
            // Nothing is drawn, so nothing is edited or saved unseen. Esc closes; a bigger pane
            // shows it again.
            if is_esc(k) {
                self.close_overrides();
            }
            return;
        }
        if self.focus == NetFocus::NetEditor {
            self.editor_key(k);
            return;
        }
        if self.ovui.rename.is_some() {
            self.rename_key(k);
            return;
        }
        if let Some(menu) = self.ovui.menu.as_mut() {
            if is_esc(k) {
                self.ovui.menu = None;
            } else if is_up(k) {
                menu.move_(-1);
            } else if is_down(k) {
                menu.move_(1);
            } else if is_enter(k) {
                let menu = self.ovui.menu.take();
                let act = menu.and_then(|m| {
                    index(m.selected, m.items.len())
                        .and_then(|i| m.items.get(i))
                        .and_then(|it| it.act.clone())
                });
                if let Some(act) = act {
                    act(self);
                }
            }
            return;
        }
        let open = self.open_group_of();
        let in_group = open.is_some();
        let rows = self.ov_rows();
        let i = clamp_index(self.ovui.selected, rows.len() as i64);
        let has = !rows.is_empty();
        let row = if has {
            index(i, rows.len()).and_then(|i| rows.get(i)).cloned().unwrap_or_default()
        } else {
            OverrideRow::default()
        };
        let group = if has { row.group.clone() } else { None };
        let rule = has && row.group.is_none();
        let picked =
            index(row.rule, self.overrides.rules.len()).and_then(|r| self.overrides.rules.get(r)).cloned();
        let (left, top, sel_row) = (self.ovui.left, self.ovui.top, self.ovui.sel_row);
        let k0 = if k.len() == 1 { k[0] } else { 0 };
        if is_esc(k) && in_group {
            self.close_group();
        } else if is_esc(k) || (k.len() == 1 && (k0 == b'q' || k0 == b'o')) {
            self.close_overrides();
        } else if is_up(k) {
            self.ovui.selected = clamp_index(i - 1, rows.len() as i64);
        } else if is_down(k) {
            self.ovui.selected = clamp_index(i + 1, rows.len() as i64);
        } else if is_shift_enter(k) {
            if has {
                self.toggle_row(&row);
            }
        } else if is_enter(k) {
            if let Some(g) = &group {
                self.open_group(&g.id);
            } else if rule {
                if let Some(r) = picked {
                    self.open_editor(r, false, "");
                }
            } else {
                self.new_override();
            }
        } else if k.len() != 1 {
        } else if k0 == b'n' {
            self.new_override();
        } else if k0 == b'N' && self.overrides.has_groups {
            self.new_group();
        } else if k0 == b'm' && in_group {
            if let Some(open) = open {
                self.toggle_group(open); // the switch at the top of a group's popup is the group's
            }
        } else if k0 == b'm' {
            self.toggle_master();
        } else if k0 == b'r' && in_group {
            if let Some(open) = open {
                self.start_rename(open);
            }
        } else if k0 == b'L' {
            show_log();
        } else if k0 == b'i' {
            let parent = self.open_group_id();
            self.import_overrides(&parent); // from a group's popup, into that group
        } else if k0 == b'e' && in_group {
            self.export_overrides(open.as_ref());
        } else if k0 == b'e' && self.has_overrides() {
            self.export_overrides(None);
        } else if !has {
        } else if k0 == b' ' {
            self.toggle_row(&row);
        } else if k0 == b'x' || k0 == 0x7f || k0 == 0x08 {
            // x or Backspace
            if let Some(g) = group {
                self.confirm_remove_group(g, left + 6, top + sel_row + 2);
                return;
            }
            if let Some(r) = picked {
                self.rule_call("overrides.remove", json!({"id": r.id}));
            }
            self.ovui.selected = clamp_index(i, rows.len() as i64 - 1);
        } else if let Some(g) = group {
            if k0 == b'r' {
                self.start_rename(g);
            } else if k0 == b'K' && self.can_move_group(&g.id, -1) {
                self.move_group(&g.id, -1);
            } else if k0 == b'J' && self.can_move_group(&g.id, 1) {
                self.move_group(&g.id, 1);
            } else if k0 == b'g' {
                self.open_group_parent_picker(g, left + 6, top + sel_row + 2);
            }
        } else if let Some(r) = picked {
            if k0 == b'd' {
                self.rule_call("overrides.duplicate", json!({"id": r.id}));
            } else if k0 == b'g' {
                // The picker opens beside the selected row.
                self.open_group_picker(r, left + 6, top + sel_row + 2);
            } else if k0 == b'K' && self.can_move_rule(row.rule, -1) {
                self.move_rule(&r, -1);
            } else if k0 == b'J' && self.can_move_rule(row.rule, 1) {
                self.move_rule(&r, 1);
            }
        }
    }

    /// overrides_mouse handles a press on whichever override popup is open.
    pub fn overrides_mouse(&mut self, m: MouseEvent) {
        if self.ovui.hidden {
            return;
        }
        if self.focus == NetFocus::NetOverrides
            && let Some(menu) = self.ovui.menu.take()
        {
            let i = menu.item_at(m.x, m.y);
            let act =
                index(i, menu.items.len()).and_then(|i| menu.items.get(i)).and_then(|it| it.act.clone());
            if m.button == 0
                && let Some(act) = act
            {
                act(self);
            }
            return;
        }
        if m.button == 64 || m.button == 65 {
            let by = if m.button == 64 { -1 } else { 1 };
            if self.focus == NetFocus::NetEditor {
                if let Some(d) = self.ovui.draft.as_mut() {
                    d.wheel(by * 3);
                }
            } else {
                self.ovui.selected = clamp_index(self.ovui.selected + by, self.ov_rows().len() as i64);
            }
            return;
        }
        if self.focus == NetFocus::NetOverrides && self.ovui.rename.is_some() && m.button & MOUSE_DRAG == 0 {
            // A press elsewhere ends renaming, as Enter does.
            self.commit_rename();
        }
        let (row, col) = (m.y - 1 - self.ovui.top, m.x - 1 - self.ovui.left);
        let found = self.ovui.hits.iter().rev().find(|h| h.row == row && col >= h.x0 && col <= h.x1);
        let Some(h) = found else { return };
        let (x0, act, drag) = (h.x0, h.act.clone(), h.drag.clone());
        if m.button & MOUSE_DRAG != 0 {
            // the pointer moved with the button held
            if let Some(drag) = drag {
                drag(self, col - x0);
            }
            return;
        }
        if m.button == 2 && self.focus == NetFocus::NetOverrides {
            if let Some(n) = self.rule_at(row) {
                self.ovui.selected = n;
                self.open_list_menu(n, m.x, m.y);
            }
            return;
        }
        if m.button == 0 {
            act(self, col - x0);
        }
    }

    /// rule_at is the list row (a group or a rule, an index into ov_rows) drawn on a row of the
    /// list popup.
    pub fn rule_at(&self, row: i64) -> Option<i64> {
        self.ovui.rule_rows.get(&row).copied()
    }

    /// overrides_box draws the open override popup and where to put it (0-based top and left).
    /// The box is empty when the pane is too small to draw it.
    pub fn overrides_box(&mut self, rows: i64, cols: i64) -> (Vec<String>, i64, i64) {
        let editor = self.focus == NetFocus::NetEditor && self.ovui.draft.is_some();
        let b = if editor { self.editor_box(rows, cols) } else { self.list_box(rows, cols) };
        self.ovui.hidden = b.is_none();
        let Some(b) = b else {
            self.ovui.hits = Vec::new();
            return (Vec::new(), 0, 0);
        };
        // Too tall: rows are cut above the footer, which holds Save and why it can't be saved.
        // The click targets under the cut move up with their rows.
        let closed = b.close();
        let (mut box_, hits, moved) = cut_popup(closed, b.hits, rows);
        self.ovui.hits = hits;
        if !editor {
            // rule_rows and sel_row belong to the list; the editor leaves them as the list drew
            // them
            let mut rule_rows = HashMap::new();
            for (&row, &n) in &self.ovui.rule_rows {
                if let Some(at) = moved(row) {
                    rule_rows.insert(at, n);
                }
            }
            self.ovui.rule_rows = rule_rows;
            if let Some(at) = moved(self.ovui.sel_row) {
                self.ovui.sel_row = at;
            }
        }
        self.ovui.top = max(0, (rows - box_.len() as i64) / 2);
        self.ovui.left = max(0, (cols - b.w) / 2);
        let top = self.ovui.top;
        if self.focus == NetFocus::NetOverrides
            && let Some(menu) = self.ovui.menu.as_mut()
        {
            // The rule menu draws over the list, in the same overlay.
            let drawn = menu.box_(rows, cols);
            for (i, row) in drawn.iter().enumerate() {
                let at = menu.top - 1 + i as i64 - top;
                if let Some(line) = index(at, box_.len()).and_then(|at| box_.get_mut(at)) {
                    line.push_str(&format!("{SGR_RESET}\x1b[{}G{}", menu.left, framed(row)));
                }
            }
        }
        (box_, self.ovui.top, self.ovui.left)
    }

    /// list_box is the app's overrides popover: the master switch, the groups and rules in
    /// precedence order, how they stand on this capture, and New override.
    pub fn list_box(&mut self, rows: i64, cols: i64) -> Option<PopupBox<Rc<dyn Fn(&mut NetViewer, i64)>>> {
        let w = min(cols, 84);
        if w < 40 || rows < 10 {
            return None;
        }
        if let Some(open) = self.open_group_of() {
            return Some(self.group_box(open, w, rows));
        }
        let mut b = new_popup_box("Overrides", w);
        b.close_row(act(|v| v.close_overrides()));
        self.ovui.rule_rows = HashMap::new();

        // The master switch, labelled with its state.
        let (mut master, mut master_style) = ("Overrides: ON", String::new());
        if !self.overrides.master_enabled {
            (master, master_style) = ("Overrides: OFF", SGR_YELLOW.to_string());
        }
        b.hit(0, TOGGLE_CELLS + cell_width(master), act(|v| v.toggle_master()));
        b.add(
            &(toggle_switch(self.overrides.master_enabled, false)
                + " "
                + &master_style
                + &clip(master, b.inner - TOGGLE_CELLS - 1)
                + SGR_RESET),
        );
        b.add("");

        let list = self.ov_rows();
        if list.is_empty() {
            b.add(&(SGR_BOLD.to_string() + &clip("No response overrides", b.inner) + SGR_RESET));
            for text in [
                "Right-click any captured request to override its response, or create one from scratch.",
                "Overrides replace the response your app receives.",
            ] {
                for part in wrap_words(text, b.inner) {
                    b.add(&(SGR_DIM.to_string() + &part + SGR_RESET));
                }
            }
        }
        self.draw_rows(&mut b, &list, rows);
        if list.is_empty() {
            b.add(""); // a drawn rule ends in its padding row
        }
        self.draw_status(&mut b);
        let mut buttons =
            vec![footer("", " New override ", &format!("{SGR_BOLD}{SGR_REV}"), act(|v| v.new_override()))];
        if self.overrides.has_groups {
            buttons.push(footer("  ", " New group ", SGR_REV, act(|v| v.new_group())));
        }
        buttons.push(footer("  ", " Import ", SGR_REV, act(|v| v.import_overrides(""))));
        if self.has_overrides() {
            buttons.push(footer("  ", " Export ", SGR_REV, act(|v| v.export_overrides(None))));
        }
        buttons.push(footer("   ", "Show log", SGR_UNDER, act(|_| show_log())));
        b.button_rows(buttons);
        self.draw_activity(&mut b);
        Some(b)
    }

    /// group_box is a group's own popup, under the group's path: its switch (or the input renaming
    /// it), the groups inside it, its rules in precedence order, how they stand on this capture,
    /// and the group's actions. Esc goes back to the popup it was opened from.
    pub fn group_box(
        &mut self,
        g: OverrideGroup,
        w: i64,
        rows: i64,
    ) -> PopupBox<Rc<dyn Fn(&mut NetViewer, i64)>> {
        // The path of the groups above it, then this group's own name, which may be newer than
        // the daemon's list (just created or renamed).
        let mut title = g.display_name();
        let parent = self.overrides.group_path(&self.overrides.parent_of(&g.id));
        if !parent.is_empty() {
            title = parent + " / " + &title;
        }
        let mut b = new_popup_box(&clip(&sanitize(&title), w - 8), w);
        b.close_row(act(|v| v.close_group()));
        self.ovui.rule_rows = HashMap::new();

        if let Some(r) = &self.ovui.rename
            && r.group.id == g.id
        {
            b.add(&render_field(&r.name, "Untitled group", true, b.inner, SGR_UNDER));
        } else {
            let (mut label, mut style) = ("Group: ON", String::new());
            if !g.enabled {
                (label, style) = ("Group: OFF", SGR_YELLOW.to_string());
            } else if !self.overrides.group_on(&g.id) {
                (label, style) = ("Group: ON (a group it is in is off)", SGR_YELLOW.to_string());
            }
            let tg = g.clone();
            b.hit(0, TOGGLE_CELLS + cell_width(label), act(move |v| v.toggle_group(tg.clone())));
            b.add(
                &(toggle_switch(g.enabled, !self.overrides.master_enabled)
                    + " "
                    + &style
                    + &clip(label, b.inner - TOGGLE_CELLS - 1)
                    + SGR_RESET),
            );
        }
        b.add("");

        let list = self.ov_rows();
        if list.is_empty() {
            b.add(&(SGR_BOLD.to_string() + &clip("No overrides in this group", b.inner) + SGR_RESET));
            for part in wrap_words(
                "Select an override in the list of all overrides and press g to move it here.",
                b.inner,
            ) {
                b.add(&(SGR_DIM.to_string() + &part + SGR_RESET));
            }
            b.add("");
        }
        self.draw_rows(&mut b, &list, rows);
        self.draw_status(&mut b);
        // The delete confirmation opens over the footer, which can wrap onto more rows in a narrow
        // pane.
        let footer_row = b.rows.len() as i64;
        let (rg, dg, eg) = (g.clone(), g.clone(), g.clone());
        b.button_rows(vec![
            footer("", " New override ", &format!("{SGR_BOLD}{SGR_REV}"), act(|v| v.new_override())),
            footer("  ", " New group ", SGR_REV, act(|v| v.new_group())),
            footer("  ", " Rename group ", SGR_REV, act(move |v| v.start_rename(rg.clone()))),
            footer(
                "  ",
                " Delete group ",
                SGR_REV,
                act(move |v| {
                    let (x, y) = (v.ovui.left + 3, v.ovui.top + footer_row + 1);
                    v.confirm_remove_group(dg.clone(), x, y);
                }),
            ),
            footer("  ", " Export group ", SGR_REV, act(move |v| v.export_overrides(Some(&eg)))),
            footer("   ", "Show log", SGR_UNDER, act(|_| show_log())),
        ]);
        self.draw_activity(&mut b);
        b
    }

    pub fn draw_status(&self, b: &mut PopupBox<Rc<dyn Fn(&mut NetViewer, i64)>>) {
        let (text, style) = self.overrides_status();
        if !text.is_empty() {
            for part in wrap_words(&sanitize(&text), b.inner) {
                b.add(&(style.clone() + &part + SGR_RESET));
            }
        }
    }

    pub fn draw_activity(&self, b: &mut PopupBox<Rc<dyn Fn(&mut NetViewer, i64)>>) {
        let mut note = self.ovui.file_note.clone();
        if !note.is_empty() {
            // In the popup, which can cover the line under the toolbar.
            let mut style = SGR_GREEN.to_string();
            if self.ovui.file_error {
                style = SGR_RED.to_string();
            } else {
                note = "↓ ".to_string() + &note;
            }
            for part in wrap_words(&sanitize(&note), b.inner) {
                b.add(&(style.clone() + &part + SGR_RESET));
            }
        }
        if !self.overrides.last_activity.is_empty() {
            b.add(
                &(SGR_DIM.to_string() + &clip(&sanitize(&self.overrides.last_activity), b.inner) + SGR_RESET),
            );
        }
    }

    /// draw_rows draws the list's rows, as many as the pane has room for around the selection.
    pub fn draw_rows(
        &mut self,
        b: &mut PopupBox<Rc<dyn Fn(&mut NetViewer, i64)>>,
        list: &[OverrideRow],
        rows: i64,
    ) {
        // A rule is its two rows and a row of padding (all three take the selection and the
        // clicks), a group its row and a row of padding, and a divider row is the margin before
        // the next one. The window moves only to keep the selection in view; it is sized for
        // rules, so groups only make it shorter.
        let n_list = list.len() as i64;
        self.ovui.selected = clamp_index(self.ovui.selected, n_list);
        let room = max(1, (rows - 14 + 1) / 4);
        self.ovui.start = follow_window(self.ovui.start, self.ovui.selected, room, n_list);
        let start = self.ovui.start;
        const SWITCH_W: i64 = TOGGLE_CELLS + 2; // the switch and a cell either side
        let mut i = start;
        while i < n_list && i < start + room {
            let Some(entry) = index(i, list.len()).and_then(|at| list.get(at)) else { break };
            if i > start {
                b.add(&(SGR_DIM.to_string() + &"─".repeat(max(0, b.inner) as usize) + SGR_RESET));
            }
            let n = i;
            if i == self.ovui.selected {
                self.ovui.sel_row = b.rows.len() as i64;
            }
            if let Some(g) = &entry.group {
                self.group_row(b, g.clone(), entry.count, entry.groups, n);
                i += 1;
                continue;
            }
            let ri = entry.rule;
            let Some(r) =
                index(ri, self.overrides.rules.len()).and_then(|at| self.overrides.rules.get(at)).cloned()
            else {
                i += 1;
                continue;
            };
            let indent = "  ";
            let dim = !self.overrides.rule_applies(&r);
            let mut name = sanitize(&r.display_name());
            if !self.rules.diagnostic(&r.id).is_empty() {
                name += " !";
            }
            let mut trailing = String::new();
            let hits = self.overrides.hit_counts.get(&r.id).copied().unwrap_or(0);
            if !self.blocked_reason(&r).is_empty() {
                trailing = "not here".to_string();
            } else if self.shadowed.get(&cw_go_upper(&r.id)).is_some_and(|s| !s.id.is_empty()) {
                trailing = "shadowed".to_string();
            } else if hits > 0 {
                trailing = format!("{hits}×");
            }
            // The switch sits at the right of the rule's three rows, so it is a big target, and a
            // rule that is off reads as off: dim, with the switch's knob at the left on grey.
            let name_w = b.inner - cell_width(&trailing) - indent.len() as i64 - 2 - SWITCH_W; // the indent, the gaps and the switch
            let first = b.rows.len() as i64;
            for row in first..first + 3 {
                self.ovui.rule_rows.insert(row, n);
            }
            let toggle = act(move |v| {
                v.ovui.selected = n;
                v.toggle_rule(ri);
            });
            let er = r.clone();
            let edit = act(move |v| {
                v.ovui.selected = n;
                v.open_editor(er.clone(), false, "");
            });
            let (mut name_style, mut trailing_style) = (SGR_BOLD.to_string(), SGR_YELLOW.to_string());
            if dim {
                (name_style, trailing_style) = (TERTIARY_STYLE.to_string(), TERTIARY_STYLE.to_string());
            }
            let sw = toggle_switch(r.enabled, !self.overrides.master_enabled);
            let mut line = format!(
                "{indent}{name_style}{}{SGR_RESET} {trailing_style}{trailing}{SGR_RESET}  {sw} ",
                fit(&name, name_w)
            );
            let mut pattern = sanitize(&r.matcher.pattern);
            if pattern.is_empty() {
                pattern = "No pattern".to_string();
            }
            let mut under = format!(
                "{indent}{}{}{SGR_RESET}",
                *TERTIARY_STYLE,
                fit(&pattern, b.inner - indent.len() as i64 - SWITCH_W)
            );
            let mut padding = String::new();
            if i == self.ovui.selected {
                line = on_row(&line, &SELECTED_ROW_STYLE, b.inner);
                under = on_row(&under, &SELECTED_ROW_STYLE, b.inner);
                padding = on_row(&padding, &SELECTED_ROW_STYLE, b.inner);
            }
            for text in [line, under, padding] {
                b.hit(0, b.inner - SWITCH_W - 1, edit.clone());
                b.hit(b.inner - SWITCH_W, b.inner - 1, toggle.clone());
                b.add(&text);
            }
            i += 1;
        }
    }

    /// group_row draws a group's row and its padding row: a marker, the name (or the input
    /// renaming it), how many rules it holds (and how many groups, when it holds any) and its
    /// switch. A click on the name opens the group's popup; a click on the switch turns it on or
    /// off.
    pub fn group_row(
        &mut self,
        b: &mut PopupBox<Rc<dyn Fn(&mut NetViewer, i64)>>,
        g: OverrideGroup,
        count: i64,
        groups: i64,
        n: i64,
    ) {
        const SWITCH_W: i64 = TOGGLE_CELLS + 2;
        let marker = "▸";
        let mut count_text = format!("({count})");
        if groups == 1 {
            count_text = format!("({count} · 1 group)");
        } else if groups > 1 {
            count_text = format!("({count} · {groups} groups)");
        }
        let name_w = b.inner - 4 - cell_width(&count_text) - 2 - SWITCH_W; // the indent and marker, the gaps and the switch
        let mut name_style = SGR_BOLD.to_string();
        if !self.overrides.group_on(&g.id) || !self.overrides.master_enabled {
            name_style = TERTIARY_STYLE.to_string(); // off, or in a group that is off
        }
        let mut name = name_style + &fit(&sanitize(&g.display_name()), name_w) + SGR_RESET;
        if let Some(r) = &self.ovui.rename
            && r.group.id == g.id
        {
            name = render_field(&r.name, "Untitled group", true, name_w, SGR_UNDER);
        }
        let mut line = format!(
            "  {marker} {name} {SGR_DIM}{count_text}{SGR_RESET}  {} ",
            toggle_switch(g.enabled, !self.overrides.master_enabled)
        );
        let mut padding = String::new();
        if n == self.ovui.selected {
            line = on_row(&line, &SELECTED_ROW_STYLE, b.inner);
            padding = on_row(&padding, &SELECTED_ROW_STYLE, b.inner);
        }
        let first = b.rows.len() as i64;
        for row in first..first + 2 {
            self.ovui.rule_rows.insert(row, n);
        }
        let id = g.id.clone();
        let expand = act(move |v| {
            v.ovui.selected = n;
            v.open_group(&id);
        });
        let toggle = act(move |v| {
            v.ovui.selected = n;
            v.toggle_group(g.clone());
        });
        for text in [line, padding] {
            b.hit(0, b.inner - SWITCH_W - 1, expand.clone());
            b.hit(b.inner - SWITCH_W, b.inner - 1, toggle.clone());
            b.add(&text);
        }
    }
}

/// wrap_words breaks text into lines of at most w cells at spaces.
pub fn wrap_words(text: &str, w: i64) -> Vec<String> {
    let mut out = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        if line.is_empty() {
            line = word.to_string();
        } else if cell_width(&line) + 1 + cell_width(word) <= w {
            line.push(' ');
            line.push_str(word);
        } else {
            out.push(std::mem::replace(&mut line, word.to_string()));
        }
    }
    if !line.is_empty() {
        out.push(line);
    }
    out.into_iter().map(|l| clip(&l, w)).collect()
}

// The editor's method chips and status shortcuts, as in the app.
pub const EDITOR_METHODS: &[&str] = &["ANY", "GET", "POST", "PUT", "PATCH", "DELETE"];
pub const QUICK_STATUSES: &[&str] = &["200", "401", "403", "404", "500", "503"];

#[derive(Default)]
pub struct HeaderRow {
    pub name: TextInput,
    pub value: TextInput,
}

/// RuleDraft is a rule being edited: the app's OverrideEditorSheet state.
#[derive(Default)]
pub struct RuleDraft {
    /// as opened; fields the editor has no control for are kept from it
    pub rule: OverrideRule,
    pub is_new: bool,
    /// what seeding from a request couldn't carry over
    pub warning: String,

    pub name: TextInput,
    pub match_: TextInput,
    pub hosts: TextInput,
    pub status: TextInput,
    pub delay: TextInput,
    /// "glob" or "regex"
    pub kind: String,
    /// empty = any
    pub methods: HashMap<String, bool>,
    /// "Don't send"; else "Send and override"
    pub respond: bool,
    pub headers: Vec<HeaderRow>,
    /// header mode, for "Send and override"
    pub merge: bool,
    pub body: TextArea,
    pub enabled: bool,

    /// the action it opened with,
    pub opened_respond: bool,
    /// its status
    pub opened_status: String,
    /// and its headers, to tell untouched defaults when the action changes
    pub opened_headers: String,

    /// the routed hosts, kept in step with the pattern
    pub sync: RoutedHostsSync,

    pub stop: EditorStop,
    /// the body has the focus but Esc put its keys back on moving between fields
    pub body_nav: bool,
    pub headers_tab: bool,
    /// the cursor inside a chip group
    pub chip: i64,
    /// the body area's height as last drawn
    pub body_rows: i64,
    /// and its first box row, for clicks
    pub body_row: i64,
    /// the first header row drawn
    pub list_top: i64,

    /// the match preview, and what it was computed for
    pub preview: String,
    pub preview_key: String,
}

/// EditorStop is where the editor's focus is: a field or group, and for header rows which one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditorStop {
    pub kind: String,
    pub i: i64,
}

// stop is Go's `editorStop{kind: kind, i: i}`.
fn stop(kind: &str, i: i64) -> EditorStop {
    EditorStop { kind: kind.to_string(), i }
}

pub fn headers_key(rows: &[HeaderRow]) -> String {
    let mut b = String::new();
    for h in rows {
        b.push_str(&(h.name.string() + "\x00" + &h.value.string() + "\x01"));
    }
    b
}

// atoi is Go's strconv.Atoi: the value and whether it parsed. Out of range, the value is the
// nearest bound, as Go returns it with its error.
fn atoi(s: &str) -> (i64, bool) {
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return (0, false);
    }
    match s.parse::<i64>() {
        Ok(n) => (n, true),
        Err(_) if s.starts_with('-') => (i64::MIN, false),
        Err(_) => (i64::MAX, false),
    }
}

impl NetViewer {
    /// open_editor opens the rule editor on a rule: a saved one, a blank one, or one seeded from a
    /// request (with what seeding couldn't carry over).
    pub fn open_editor(&mut self, rule: OverrideRule, is_new: bool, warning: &str) {
        let mut d = RuleDraft {
            rule: rule.clone(),
            is_new,
            warning: warning.to_string(),
            kind: rule.matcher.kind.clone(),
            methods: HashMap::new(),
            enabled: rule.enabled,
            stop: stop("name", 0),
            ..Default::default()
        };
        if d.kind != "regex" {
            d.kind = "glob".to_string();
        }
        d.name.set(&rule.name);
        d.match_.set(&rule.matcher.pattern);
        for m in &rule.matcher.methods {
            d.methods.insert(cw_go_upper(m), true);
        }
        d.sync = initial_routed_hosts(&rule.routed_hosts, &derived_routed_hosts(&rule.matcher));
        d.show_hosts();
        if rule.delay_millis != 0 {
            d.delay.set(&rule.delay_millis.to_string());
        }
        let list: Vec<HeaderPair>;
        let body: Option<BodyRef>;
        if rule.action.kind == "editResponse" {
            let edit = &rule.action.edit;
            list = edit.headers.clone();
            body = edit.body.clone();
            d.merge = edit.header_mode != "replace";
            if let Some(code) = edit.status_code {
                d.status.set(&code.to_string());
            }
        } else {
            d.respond = true;
            list = rule.action.respond.headers.clone();
            body = Some(rule.action.respond.body.clone());
            let mut status = rule.action.respond.status_code;
            if rule.action.kind != "respond" {
                // an action the editor has no control for opens as a fresh one
                status = 200;
            }
            d.status.set(&status.to_string());
        }
        for h in list {
            let mut row = HeaderRow::default();
            row.name.set(&h.name);
            row.value.set(&h.value);
            d.headers.push(row);
        }
        if let Some(body) = body {
            // A body that can't be read (a missing blob, not UTF-8) opens empty, as in the app.
            let text = load_body_text(&body).unwrap_or_default();
            d.body.set(&text);
        } else {
            d.body.set("");
        }
        d.opened_respond = d.respond;
        d.opened_status = d.status.string();
        d.opened_headers = headers_key(&d.headers);
        self.ovui.from_list = self.focus == NetFocus::NetOverrides;
        self.ovui.draft = Some(d);
        self.focus = NetFocus::NetEditor;
    }
}

impl RuleDraft {
    pub fn matcher(&self) -> RuleMatcher {
        // Methods the chips don't show (a seeded HEAD, say) stay in the set.
        let mut methods: Vec<String> = self.methods.keys().cloned().collect();
        methods.sort();
        RuleMatcher { pattern: self.match_.string(), kind: self.kind.clone(), methods }
    }

    /// show_hosts puts the routed hosts in the Hosts to route field: sorted, comma-separated.
    pub fn show_hosts(&mut self) {
        let mut hosts = self.sync.hosts.clone();
        hosts.sort();
        self.hosts.set(&hosts.join(", "));
    }

    /// matcher_changed brings the routed hosts in step after the pattern or its kind changed: a
    /// host the pattern names replaces them, and hosts that came from the old pattern don't
    /// outlive it.
    pub fn matcher_changed(&mut self) {
        self.sync = self.sync.after_matcher_change(&derived_routed_hosts(&self.matcher()));
        self.show_hosts();
    }

    /// needs_hosts is when the pattern names no host to route, so the user must
    /// (OverrideEditorSheet.needsExplicitHosts).
    pub fn needs_hosts(&self) -> bool {
        !self.match_.string().trim().is_empty() && derived_routed_hosts(&self.matcher()).is_empty()
    }

    /// parsed_hosts is the Hosts to route field: comma-separated, trimmed, lowercased.
    pub fn parsed_hosts(&self) -> Vec<String> {
        self.hosts
            .string()
            .split(',')
            .map(|part| cw_go_lower(part.trim()))
            .filter(|host| !host.is_empty())
            .collect()
    }

    /// routed_hosts is the hosts the rule routes.
    pub fn routed_hosts(&self) -> Vec<String> {
        self.sync.hosts.clone()
    }

    /// pattern_problem is why the pattern can't be used, "" when it can. A regex Go can't compile
    /// but the app's engine may (lookaround, backreferences) is let through: jacad applies it,
    /// and the pane just can't preview it.
    pub fn pattern_problem(&self) -> String {
        let m = self.matcher();
        let msg = pattern_error(&m);
        if !msg.is_empty() && m.kind == "regex" && regex_may_need_icu(&m.pattern) {
            return String::new();
        }
        msg
    }

    /// blocked is why the rule can't be saved yet, "" when it can (OverrideEditorSheet's
    /// save-blocked reason).
    pub fn blocked(&self) -> String {
        if self.match_.string().trim().is_empty() {
            return "Enter a URL or pattern to match.".to_string();
        }
        if !self.pattern_problem().is_empty() {
            return "Fix the pattern to save.".to_string();
        }
        if self.needs_hosts() && self.sync.hosts.is_empty() {
            return "Add at least one host to route.".to_string();
        }
        String::new()
    }

    pub fn header_pairs(&self) -> Vec<HeaderPair> {
        let mut out = Vec::new();
        for h in &self.headers {
            let name = h.name.string();
            if !name.is_empty() {
                out.push(HeaderPair { name, value: h.value.string() });
            }
        }
        out
    }

    /// build is the rule as the form stands (OverrideEditorSheet.save).
    pub fn build(&self) -> Res<OverrideRule> {
        let mut r = self.rule.clone();
        r.name = self.name.string();
        if r.name.trim().is_empty() {
            r.name = self.match_.string();
        }
        r.matcher = self.matcher();
        r.enabled = self.enabled;
        r.routed_hosts = self.routed_hosts();
        r.delay_millis = atoi(self.delay.string().trim()).0;
        let (mut status, status_ok) = atoi(self.status.string().trim());
        let text = self.body.string();
        if self.respond {
            if !status_ok {
                status = 200;
            }
            let (body, err) = make_body_ref(&text);
            if let Some(err) = err {
                return Err(err);
            }
            r.action = RuleAction {
                kind: "respond".to_string(),
                respond: RespondSpec { status_code: status, headers: self.header_pairs(), body },
                ..Default::default()
            };
            return Ok(r);
        }
        // Send and override: a blank status or body keeps the origin's.
        let mut edit = ResponseEdit {
            header_mode: "replace".to_string(),
            headers: self.header_pairs(),
            remove_headers: self.rule.action.edit.remove_headers.clone(),
            ..Default::default()
        };
        if self.merge {
            edit.header_mode = "merge".to_string();
        }
        if status_ok {
            edit.status_code = Some(status);
        }
        if !text.is_empty() {
            let (body, err) = make_body_ref(&text);
            if let Some(err) = err {
                return Err(err);
            }
            edit.body = Some(body);
        }
        r.action = RuleAction { kind: "editResponse".to_string(), edit, ..Default::default() };
        Ok(r)
    }

    /// set_respond switches the action. Going to "Send and override", a status and headers that
    /// are still the ones the rule opened with as "Don't send" are dropped, so the real
    /// response's show through, and the headers merge.
    pub fn set_respond(&mut self, respond: bool) {
        if self.respond == respond {
            return;
        }
        self.respond = respond;
        if respond || !self.opened_respond {
            return;
        }
        if self.status.string() == self.opened_status {
            self.status.set("");
        }
        if headers_key(&self.headers) == self.opened_headers {
            self.headers = Vec::new();
        }
        self.merge = true;
    }

    /// stops are the editor's focus stops in order, for what the form currently shows.
    pub fn stops(&self) -> Vec<EditorStop> {
        let mut s = vec![stop("name", 0), stop("match", 0), stop("kind", 0)];
        if self.kind == "glob" && generalize_pattern(&self.match_.string()) != self.match_.string() {
            s.push(stop("generalize", 0));
        }
        s.push(stop("methods", 0));
        if self.needs_hosts() {
            s.push(stop("hosts", 0));
        }
        s.extend([stop("action", 0), stop("status", 0), stop("delay", 0), stop("tab", 0)]);
        if !self.headers_tab {
            s.extend([stop("format", 0), stop("body", 0)]);
        } else {
            if !self.respond {
                s.push(stop("hmode", 0));
            }
            s.push(stop("hadd", 0));
            for i in 0..self.headers.len() as i64 {
                s.extend([stop("hname", i), stop("hvalue", i), stop("hremove", i)]);
            }
        }
        s.extend([stop("enabled", 0), stop("save", 0)]);
        s
    }

    pub fn move_stop(&mut self, by: i64) {
        let stops = self.stops();
        let mut at = 0;
        for (i, s) in stops.iter().enumerate() {
            if *s == self.stop {
                at = i as i64;
            }
        }
        let n = stops.len() as i64;
        if let Some(next) = index((at + by + n).rem_euclid(max(n, 1)), stops.len()).and_then(|i| stops.get(i))
        {
            self.stop = next.clone();
        }
        self.chip = 0;
        self.body_nav = false;
    }

    /// editing_body is when the keys go to the body's text: it has the focus and Esc hasn't put
    /// them back on moving between fields.
    pub fn editing_body(&self) -> bool {
        self.stop.kind == "body" && !self.body_nav
    }

    /// wheel scrolls the body or the headers list.
    pub fn wheel(&mut self, by: i64) {
        if self.headers_tab {
            self.list_top = max(0, self.list_top + by);
            return;
        }
        self.body.ensure();
        self.body.row = max(0, min(self.body.row + by, self.body.lines.len() as i64 - 1));
        let len = index(self.body.row, self.body.lines.len())
            .and_then(|r| self.body.lines.get(r))
            .map_or(0, |l| l.len());
        self.body.col = min(self.body.col, len as i64);
    }

    /// format pretty-prints a JSON body; anything else is left alone.
    pub fn format(&mut self) {
        let text = self.body.string().trim().to_string();
        if valid_json_document(&text) {
            self.body.replace(&net_body_text(text.as_bytes(), "application/json")); // one undo step
        }
    }
}

/// valid_json_document is whether text is a JSON object or array, which is what the app's parser
/// accepts as a document (a bare number or string is not one).
pub fn valid_json_document(text: &str) -> bool {
    (text.starts_with('{') || text.starts_with('['))
        && json_depth_within(text, JSON_MAX_DEPTH)
        && serde_json::from_str::<Ignore>(text).is_ok()
}

/// JSON_MAX_DEPTH is the nesting depth Go's json.Valid accepts (the scanner's maxNestingDepth).
const JSON_MAX_DEPTH: usize = 10000;

/// json_depth_within is whether text never nests '[' and '{' deeper than max outside strings.
/// serde_json's IgnoredAny counts no depth, so this check stands in for Go's limit. A malformed
/// text can count wrong here, but serde_json refuses it anyway.
fn json_depth_within(text: &str, max: usize) -> bool {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for b in text.bytes() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'[' | b'{' => {
                depth += 1;
                if depth > max {
                    return false;
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    true
}

impl RuleDraft {
    /// body_status is the line under the body editor: JSON is advisory and never blocks saving.
    /// It returns the text and whether it is a caution.
    pub fn body_status(&self) -> (String, bool) {
        let raw = self.body.string();
        if raw.trim().is_empty() {
            return ("Empty body".to_string(), false);
        }
        if valid_json_document(raw.trim()) {
            return ("Valid JSON · ".to_string() + &format_net_size(raw.len() as i64), false);
        }
        ("Not valid JSON · ".to_string() + &format_net_size(raw.len() as i64) + " — saved anyway", true)
    }
}

impl NetViewer {
    /// match_preview is the editor's line on what the pattern matches among the captured
    /// requests, and whether it is a caution. d is the open draft, taken out of `ovui` while the
    /// editor draws (it caches the preview in d).
    pub fn match_preview(&self, d: &mut RuleDraft) -> (String, bool) {
        let m = d.matcher();
        if m.pattern.trim().is_empty() {
            return ("Enter a pattern to see what it matches.".to_string(), false);
        }
        if !pattern_error(&m).is_empty() {
            return (String::new(), false); // nothing to say about a pattern the pane can't run
        }
        // Recomputed per 50 captured requests, as the app does, so a busy capture doesn't rescan
        // each frame.
        let key = format!(
            "{}\x00{}\x00{}\x00{}\x00{}",
            m.pattern,
            m.kind,
            m.methods.join(","),
            d.rule.routed_hosts.join(","),
            self.txns.len() / 50
        );
        if key != d.preview_key {
            let mut probe = d.rule.clone();
            probe.matcher = m;
            probe.enabled = true;
            probe.scope = RuleScope::default();
            let set = compile_rules(&[probe], true);
            let mut count = 0;
            for t in &self.txns {
                if set.matching_rule_on(&t.url, &t.method, self.transport(), &self.device.id).is_some() {
                    count += 1;
                }
            }
            d.preview_key = key;
            d.preview = format!("Matches {count} of {} captured", self.txns.len());
            if count == 0 {
                d.preview = String::new();
            }
        }
        if d.preview.is_empty() {
            return (
                "Nothing captured so far matches this pattern. It will still apply to future requests."
                    .to_string(),
                true,
            );
        }
        (d.preview.clone(), false)
    }

    /// save_draft saves the rule and closes the editor, when nothing blocks it.
    pub fn save_draft(&mut self) {
        let Some(d) = self.ovui.draft.as_ref() else { return };
        if !d.blocked().is_empty() {
            return;
        }
        let rule = match d.build() {
            Ok(rule) => rule,
            Err(err) => {
                self.err = err.to_string();
                return;
            }
        };
        self.rule_call("overrides.save", json!({"rule": value(&rule)}));
        self.close_editor();
    }

    /// close_editor goes back to where the editor was opened from: the overrides list or the
    /// request list.
    pub fn close_editor(&mut self) {
        self.ovui.draft = None;
        if self.ovui.from_list {
            self.open_overrides_list();
            return;
        }
        self.focus = NetFocus::NetList;
    }

    /// editor_key: Tab and Shift-Tab move between fields, Ctrl-S saves, Esc closes without saving.
    /// In a chip group the arrows move and Space toggles. In the body the keys edit it
    /// (TextArea::handle): Tab indents and Shift-Tab takes a level off, Ctrl-C and Ctrl-X copy and
    /// cut its selection, and Esc hands the keys back to moving between fields (Tab and Shift-Tab
    /// then move again). Ctrl-S, or ⌘S where the terminal passes it on, saves from anywhere.
    pub fn editor_key(&mut self, k: &[u8]) {
        let Some(d) = self.ovui.draft.as_mut() else {
            self.close_editor();
            return;
        };
        if is_esc(k) && d.editing_body() {
            // Esc leaves the body's text, so Tab moves on again; a second Esc closes the editor.
            d.body_nav = true;
            return;
        }
        if is_esc(k) {
            self.close_editor();
            return;
        }
        if k == [0x13] || k == b"\x1b[115;9u" {
            // Ctrl-S or ⌘S
            self.save_draft();
            return;
        }
        if k == [0x03] || k == b"\x1b[99;9u" {
            // Ctrl-C or ⌘C copies the body's selection
            let text = d.body.selected_text();
            if d.stop.kind == "body" && !text.is_empty() {
                self.copy(&text);
            }
            return;
        }
        if k == [0x18] || k == b"\x1b[120;9u" {
            // Ctrl-X or ⌘X cuts it
            if d.stop.kind == "body" {
                let text = d.body.cut();
                if !text.is_empty() {
                    self.copy(&text);
                }
            }
            return;
        }
        if k == b"\x1b\t" {
            // Esc and Tab together: out of the body to the next field
            d.move_stop(1);
            return;
        }
        if k == b"\x1b[Z" && !d.editing_body() {
            // In the body Shift-Tab takes a level of indent off, as Tab adds one.
            d.move_stop(-1);
            return;
        }
        if k == b"\t" && !d.editing_body() {
            // In the body Tab indents (TextArea::handle); Esc first puts it back on moving on.
            d.move_stop(1);
            return;
        }
        let keys = EditorKeys {
            k,
            left: k == b"\x1b[D" || k == b"\x1bOD",
            right: k == b"\x1b[C" || k == b"\x1bOC",
            press: is_enter(k) || k == b" ",
        };
        let before = d.matcher();
        let hosts_before = d.hosts.string();
        let mut save = false;
        let kind = d.stop.kind.clone();
        match kind.as_str() {
            "name" => keys.text(d, |d| Some(&mut d.name)),
            "match" => keys.text(d, |d| Some(&mut d.match_)),
            "hosts" => keys.text(d, |d| Some(&mut d.hosts)),
            "status" => keys.text(d, |d| Some(&mut d.status)),
            "delay" => keys.text(d, |d| Some(&mut d.delay)),
            "kind" => keys.group(d, 2, |d, i| d.kind = ["glob", "regex"][i as usize % 2].to_string()),
            "generalize" => {
                if keys.button(d) {
                    d.match_.set(&generalize_pattern(&d.match_.string()));
                    d.stop = stop("methods", 0); // the Generalize stop is gone with the change
                }
            }
            "methods" => keys.group(d, EDITOR_METHODS.len() as i64, |d, i| d.toggle_method(i)),
            "action" => keys.group(d, 2, |d, i| d.set_respond(i == 0)),
            "tab" => keys.group(d, 2, |d, i| d.headers_tab = i == 1),
            "format" => {
                if keys.button(d) {
                    d.format();
                }
            }
            "body" => {
                if d.body_nav {
                    // Moving between fields: the arrows step, Enter goes back to editing the text.
                    if is_enter(k) {
                        d.body_nav = false;
                    } else if is_arrow_down(k) || keys.right {
                        d.move_stop(1);
                    } else if is_arrow_up(k) || keys.left {
                        d.move_stop(-1);
                    }
                } else {
                    let page = max(1, d.body_rows - 1);
                    d.body.handle(k, page);
                }
            }
            "hmode" => keys.group(d, 2, |d, i| d.merge = i == 1),
            "hadd" => {
                if keys.button(d) {
                    d.headers.push(HeaderRow::default());
                    d.stop = stop("hname", d.headers.len() as i64 - 1);
                }
            }
            "hname" => {
                let i = d.stop.i;
                if i < d.headers.len() as i64 {
                    keys.text(d, |d| {
                        index(i, d.headers.len()).and_then(|i| d.headers.get_mut(i)).map(|h| &mut h.name)
                    });
                }
            }
            "hvalue" => {
                let i = d.stop.i;
                if i < d.headers.len() as i64 {
                    keys.text(d, |d| {
                        index(i, d.headers.len()).and_then(|i| d.headers.get_mut(i)).map(|h| &mut h.value)
                    });
                }
            }
            "hremove" => {
                if keys.button(d) {
                    let i = d.stop.i;
                    d.remove_header(i);
                }
            }
            "enabled" => {
                if keys.button(d) {
                    d.enabled = !d.enabled;
                }
            }
            "save" => save = keys.button(d),
            _ => d.stop = stop("name", 0),
        }
        if save {
            self.save_draft();
        }
        // Go defers this, so it runs after the save too, on the draft as it then stands.
        if let Some(d) = self.ovui.draft.as_mut() {
            let after = d.matcher();
            if after.pattern != before.pattern || after.kind != before.kind {
                d.matcher_changed();
            } else if d.hosts.string() != hosts_before {
                d.sync = routed_hosts_after_user_edit(&d.parsed_hosts());
            }
        }
    }
}

// EditorKeys is a key in the editor and how it reads: Go's text, group and button closures.
struct EditorKeys<'a> {
    k: &'a [u8],
    left: bool,
    right: bool,
    press: bool,
}

impl EditorKeys<'_> {
    // text is a key in a text field: Enter and Down move on, Up moves back, the rest edit it.
    fn text(&self, d: &mut RuleDraft, field: impl FnOnce(&mut RuleDraft) -> Option<&mut TextInput>) {
        if is_enter(self.k) || is_arrow_down(self.k) {
            d.move_stop(1);
        } else if is_arrow_up(self.k) {
            d.move_stop(-1);
        } else if let Some(t) = field(d) {
            t.handle(self.k);
        }
    }

    // group is a key in a group of n chips: the arrows move the cursor, Enter or Space picks.
    fn group(&self, d: &mut RuleDraft, n: i64, pick: impl FnOnce(&mut RuleDraft, i64)) {
        if self.left {
            d.chip = (d.chip - 1 + n).rem_euclid(n);
        } else if self.right {
            d.chip = (d.chip + 1).rem_euclid(n);
        } else if self.press {
            let chip = d.chip;
            pick(d, chip);
        } else if is_arrow_down(self.k) {
            d.move_stop(1);
        } else if is_arrow_up(self.k) {
            d.move_stop(-1);
        }
    }

    // button is a key on a button: true when it presses it, else the arrows move off it.
    fn button(&self, d: &mut RuleDraft) -> bool {
        if self.press {
            return true;
        }
        if is_arrow_down(self.k) || self.right {
            d.move_stop(1);
        } else if is_arrow_up(self.k) || self.left {
            d.move_stop(-1);
        }
        false
    }
}

impl RuleDraft {
    pub fn toggle_method(&mut self, i: i64) {
        if i == 0 {
            // ANY clears the set
            self.methods = HashMap::new();
            return;
        }
        let Some(method) = index(i, EDITOR_METHODS.len()).and_then(|i| EDITOR_METHODS.get(i)) else { return };
        if self.methods.get(*method).copied().unwrap_or(false) {
            self.methods.remove(*method);
        } else {
            self.methods.insert(method.to_string(), true);
        }
    }

    pub fn remove_header(&mut self, i: i64) {
        let Some(at) = index(i, self.headers.len()) else { return };
        self.headers.remove(at);
        self.stop = stop("hadd", 0);
    }
}

/// FormColumn builds one column of a popup line by line, each line exactly its width, recording
/// clickable spans by line and column.
#[derive(Clone)]
pub struct FormColumn<A> {
    pub w: i64,
    pub lines: Vec<String>,
    pub hits: Vec<BoxHit<A>>,
}

// Go builds `&formColumn{w: w}` with the other fields at zero; this is that zero for any action
// type.
impl<A> Default for FormColumn<A> {
    fn default() -> Self {
        FormColumn { w: 0, lines: Vec::new(), hits: Vec::new() }
    }
}

impl<A: Clone> FormColumn<A> {
    /// add appends a line, filled out to the column's width (a line too wide is cut, plain).
    pub fn add(&mut self, content: &str) {
        let mut content = content.to_string();
        if cell_width(&strip_sgr(&content)) > self.w {
            content = clip(&strip_sgr(&content), self.w);
        }
        self.lines.push(pad_styled(&content, self.w) + SGR_RESET);
    }

    /// hit makes columns x0..x1 of the next n lines clickable.
    pub fn hit(&mut self, n: i64, x0: i64, x1: i64, act: A) {
        for i in 0..n {
            self.hits.push(BoxHit { row: self.lines.len() as i64 + i, x0, x1, act: act.clone(), drag: None });
        }
    }

    /// button appends a clickable label to a line being built.
    /// Go's `act func()`: the caller passes an A that ignores the column.
    pub fn button(&mut self, row: &mut String, label: &str, style: &str, act: A) {
        let x = cell_width(&strip_sgr(row));
        self.hit(1, x, x + cell_width(label) - 1, act);
        row.push_str(style);
        row.push_str(label);
        row.push_str(SGR_RESET);
    }
}

// NetColAct as the editor's columns hold it.
type EditorAct = Rc<dyn Fn(&mut NetViewer, i64)>;

// on_draft is an editor action: Go's closures over the draft reach it through the viewer.
fn on_draft(f: impl Fn(&mut RuleDraft, i64) + 'static) -> EditorAct {
    Rc::new(move |v: &mut NetViewer, col: i64| {
        if let Some(d) = v.ovui.draft.as_mut() {
            f(d, col);
        }
    })
}

// EditorForm is what editor_box's closures share: the layout and the draft as drawn.
struct EditorForm {
    wide: bool,
    label_w: i64,
}

impl EditorForm {
    // focus is a click that puts the focus on a stop.
    fn focus(kind: &str) -> EditorAct {
        let kind = kind.to_string();
        on_draft(move |d, _| {
            d.stop = stop(&kind, 0);
            d.chip = 0;
        })
    }

    fn label(&self, text: &str, focused: bool) -> String {
        if focused {
            return SGR_BOLD.to_string() + &fit(text, self.label_w) + SGR_RESET;
        }
        SGR_DIM.to_string() + &fit(text, self.label_w) + SGR_RESET
    }

    // field adds a labelled text field w cells wide: a box when there is room, else one line.
    #[allow(clippy::too_many_arguments)]
    fn field(
        &self,
        c: &mut FormColumn<EditorAct>,
        d: &RuleDraft,
        name: &str,
        kind: &str,
        t: &TextInput,
        placeholder: &str,
        w: i64,
    ) {
        let at = d.stop.kind == kind;
        if !self.wide {
            c.hit(1, 0, self.label_w + w - 1, Self::focus(kind));
            c.add(&(self.label(name, at) + &render_field(t, placeholder, at, w, SGR_UNDER)));
            return;
        }
        let [top, mid, bottom] = boxed_field(t, placeholder, at, w, "");
        let pad = " ".repeat(max(0, self.label_w) as usize);
        c.hit(3, 0, self.label_w + w - 1, Self::focus(kind));
        c.add(&(pad.clone() + &top));
        c.add(&(self.label(name, at) + &mid));
        c.add(&(pad + &bottom));
    }

    // chips draws a group of chips: the chosen ones as filled buttons, the cursor's bracketed
    // while the group has the focus. A click on one picks it.
    fn chips(
        c: &mut FormColumn<EditorAct>,
        d: &RuleDraft,
        row: &mut String,
        kind: &str,
        labels: &[&str],
        on: impl Fn(i64) -> bool,
        pick: Rc<dyn Fn(&mut RuleDraft, i64)>,
    ) {
        for (i, text) in labels.iter().enumerate() {
            let i = i as i64;
            let (mut style, mut open, mut shut) = (String::new(), " ".to_string(), " ".to_string());
            if on(i) {
                style = BUTTON_STYLE.to_string();
            }
            if d.stop.kind == kind && d.chip == i {
                open = SGR_BOLD.to_string() + "[" + SGR_RESET;
                shut = SGR_BOLD.to_string() + "]" + SGR_RESET;
            }
            let x = cell_width(&strip_sgr(row));
            let (kind, pick) = (kind.to_string(), pick.clone());
            c.hit(
                1,
                x,
                x + cell_width(text) + 3,
                on_draft(move |d, _| {
                    d.stop = stop(&kind, 0);
                    d.chip = i;
                    pick(d, i);
                }),
            );
            row.push_str(&format!("{open}{style} {text} {SGR_RESET}{shut} "));
        }
    }

    fn note(&self, c: &mut FormColumn<EditorAct>, text: &str, style: &str) {
        for part in wrap_words(text, c.w - self.label_w) {
            c.add(&(" ".repeat(max(0, self.label_w) as usize) + style + &part + SGR_RESET));
        }
    }

    fn gap(&self, c: &mut FormColumn<EditorAct>) {
        if self.wide {
            c.add("");
        }
    }
}

impl NetViewer {
    /// editor_box is the app's rule editor. In a pane with room it is the sheet's layout: the
    /// settings form on the left with boxed fields, the response (Body or Headers) on the right,
    /// and the footer under both. In a smaller pane the two stack in one column with one-line
    /// fields.
    pub fn editor_box(&mut self, rows: i64, cols: i64) -> Option<PopupBox<Rc<dyn Fn(&mut NetViewer, i64)>>> {
        let wide = cols >= 120 && rows >= 30;
        let mut w = min(cols, 124);
        if wide {
            w = min(cols - 2, 156);
        }
        if w < 60 || rows < 16 {
            return None;
        }
        // The draft is out of the viewer while the editor draws; it goes back before returning.
        let mut d = self.ovui.draft.take()?;
        let b = self.editor_form(&mut d, wide, w, rows);
        self.ovui.draft = Some(d);
        Some(b)
    }

    // editor_form is editor_box's drawing, with the draft taken out of the viewer.
    fn editor_form(&mut self, d: &mut RuleDraft, wide: bool, w: i64, rows: i64) -> PopupBox<EditorAct> {
        let mut title = "Edit response override";
        if d.is_new {
            title = "New response override";
        }
        let mut b = new_popup_box(title, w);
        b.close_row(act(|v| v.close_editor()));
        let inner = b.inner;
        let (mut left_w, mut right_w) = (inner, inner);
        if wide {
            left_w = 74;
            right_w = inner - left_w - 3;
        }
        let label_w = 16;
        let form = EditorForm { wide, label_w };
        let at = |d: &RuleDraft, kind: &str| d.stop.kind == kind;
        let mut c: FormColumn<EditorAct> = FormColumn { w: left_w, ..Default::default() };
        let indent = " ".repeat(label_w as usize);

        // What to match.
        form.field(&mut c, d, "Name", "name", &d.name, "Product state stub", left_w - label_w);
        form.field(
            &mut c,
            d,
            "Match",
            "match",
            &d.match_,
            "https://api.example.com/v1/users/*",
            left_w - label_w,
        );
        let msg = d.pattern_problem();
        if !msg.is_empty() {
            form.note(&mut c, &sanitize(&msg), &SGR_RED);
        }
        let mut row = indent.clone();
        let is_regex = d.kind == "regex";
        EditorForm::chips(
            &mut c,
            d,
            &mut row,
            "kind",
            &["Glob", "Regex"],
            |i| is_regex == (i == 1),
            Rc::new(|d: &mut RuleDraft, i: i64| {
                d.kind = ["glob", "regex"][i as usize % 2].to_string();
                d.matcher_changed();
            }),
        );
        if d.kind == "glob" && generalize_pattern(&d.match_.string()) != d.match_.string() {
            let mut style = SGR_UNDER.to_string();
            if at(d, "generalize") {
                style = format!("{SGR_BOLD}{SGR_REV}");
            }
            row.push(' ');
            c.button(
                &mut row,
                "Generalize",
                &style,
                on_draft(|d, _| {
                    d.match_.set(&generalize_pattern(&d.match_.string()));
                    d.matcher_changed();
                }),
            );
        }
        c.add(&row);
        row = indent.clone();
        let methods = d.methods.clone();
        EditorForm::chips(
            &mut c,
            d,
            &mut row,
            "methods",
            EDITOR_METHODS,
            |i| {
                if i == 0 {
                    return methods.is_empty();
                }
                index(i, EDITOR_METHODS.len())
                    .and_then(|i| EDITOR_METHODS.get(i))
                    .is_some_and(|m| methods.get(*m).copied().unwrap_or(false))
            },
            Rc::new(|d: &mut RuleDraft, i: i64| d.toggle_method(i)),
        );
        c.add(&row);
        if d.kind == "glob" {
            form.note(
                &mut c,
                "`*` one segment · `**` any depth · query ignored unless you write `?`",
                SGR_DIM,
            );
        } else {
            form.note(
                &mut c,
                "Regex matching runs on your Mac. It applies wherever Jaca terminates the request — in-process agent capture and HTTPS decryption — but a rule still needs a host to route.",
                SGR_DIM,
            );
        }
        // What the pattern matches so far, in a box of its own as in the app.
        let (preview, caution) = self.match_preview(d);
        if !preview.is_empty() {
            let mut style = String::new();
            if caution {
                style = SGR_YELLOW.to_string();
            }
            if !wide {
                form.note(&mut c, &preview, &style);
            } else {
                let box_w = left_w - label_w;
                let rule = "─".repeat(max(0, box_w - 2) as usize);
                c.add(&format!("{indent}{SGR_DIM}╭{rule}╮"));
                for part in wrap_words(&preview, box_w - 4) {
                    c.add(&format!(
                        "{indent}{SGR_DIM}│{SGR_RESET} {style}{}{SGR_RESET} {SGR_DIM}│",
                        fit(&part, box_w - 4)
                    ));
                }
                c.add(&format!("{indent}{SGR_DIM}╰{rule}╯"));
            }
        }
        if d.needs_hosts() {
            form.note(&mut c, &self.transport().hosts_notice(), &SGR_YELLOW);
            form.field(
                &mut c,
                d,
                "Hosts to route",
                "hosts",
                &d.hosts,
                "api.example.com, auth.example.com",
                left_w - label_w,
            );
        }
        if wide {
            c.add(&(SGR_DIM.to_string() + &"─".repeat(max(0, left_w) as usize)));
        }

        // What to do with a match.
        row = form.label("Action", at(d, "action"));
        let respond = d.respond;
        EditorForm::chips(
            &mut c,
            d,
            &mut row,
            "action",
            &["Don't send", "Send and override"],
            |i| respond == (i == 0),
            Rc::new(|d: &mut RuleDraft, i: i64| d.set_respond(i == 0)),
        );
        c.add(&row);
        if d.respond {
            form.note(&mut c, "The request never leaves the device. Jaca answers it.", SGR_DIM);
        } else {
            let text = self.transport().origin_explainer();
            if !text.is_empty() {
                form.note(&mut c, &text, &SGR_YELLOW);
            }
        }
        if !d.warning.is_empty() {
            form.note(&mut c, &d.warning, &SGR_YELLOW);
        }
        form.gap(&mut c);
        let mut status_hint = "200";
        if !d.respond {
            status_hint = "Original";
        }
        form.field(&mut c, d, "Status", "status", &d.status, status_hint, 14);
        row = indent.clone();
        for code in QUICK_STATUSES {
            let mut style = SGR_DIM.to_string();
            if d.status.string() == *code {
                style = BUTTON_STYLE.to_string();
            }
            c.button(&mut row, &format!(" {code} "), &style, on_draft(move |d, _| d.status.set(code)));
            row.push(' ');
        }
        c.add(&row);
        form.field(&mut c, d, "Delay (ms)", "delay", &d.delay, "0", 14);
        let left = c;

        // The response: Body or Headers, with that tab's tools at the right.
        let mut c: FormColumn<EditorAct> = FormColumn { w: right_w, ..Default::default() };
        let named = d.headers.iter().filter(|h| !h.name.string().is_empty()).count();
        let mut headers_title = "Headers".to_string();
        if named > 0 {
            headers_title = format!("Headers ({named})");
        }
        let tool_style = |d: &RuleDraft, kind: &str| -> String {
            if at(d, kind) {
                return format!("{SGR_BOLD}{SGR_REV}");
            }
            SGR_UNDER.to_string()
        };
        let add_header = on_draft(|d, _| {
            d.headers.push(HeaderRow::default());
            d.stop = stop("hname", d.headers.len() as i64 - 1);
        });
        row = String::new();
        let headers_tab = d.headers_tab;
        EditorForm::chips(
            &mut c,
            d,
            &mut row,
            "tab",
            &["Body", &headers_title],
            |i| headers_tab == (i == 1),
            Rc::new(|d: &mut RuleDraft, i: i64| d.headers_tab = i == 1),
        );
        row.push_str("  ");
        if !d.headers_tab {
            c.button(&mut row, "Format", &tool_style(d, "format"), on_draft(|d, _| d.format()));
        } else {
            if d.respond {
                // Merge needs the real response, so "Don't send" is fixed on Replace.
                row.push_str(&format!("{SGR_DIM} Replace {SGR_RESET}  "));
            } else {
                let merge = d.merge;
                EditorForm::chips(
                    &mut c,
                    d,
                    &mut row,
                    "hmode",
                    &["Replace", "Merge"],
                    |i| merge == (i == 1),
                    Rc::new(|d: &mut RuleDraft, i: i64| d.merge = i == 1),
                );
                row.push(' ');
            }
            c.button(&mut row, "Add header", &tool_style(d, "hadd"), add_header);
        }
        c.add(&row);

        // The editing area takes the height that is left: beside the form when wide, under it
        // when not.
        let mut total = min(rows, 60) - 6; // less the border, the close rows, the footer rows and the border
        let mut area = total - left.lines.len() as i64 - 3;
        let mut frame = 0; // cells the area's own border takes on each side
        if wide {
            total = min(rows - 2, 50) - 6;
            area = max(left.lines.len() as i64, total) - 4;
            frame = 2;
        }
        area = max(3, area);
        d.body_rows = area;
        let editing = d.editing_body()
            || d.stop.kind.starts_with("hn")
            || d.stop.kind.starts_with("hv")
            || at(d, "hremove");
        let mut edge = SGR_DIM.to_string();
        if editing {
            edge = BORDER_STYLE.to_string() + SGR_BOLD;
        }
        let area_w = right_w - 2 * frame;
        let rule = "─".repeat(max(0, right_w - 2) as usize);
        let framed_line = |c: &mut FormColumn<EditorAct>, content: &str| {
            if !wide {
                c.add(content);
                return;
            }
            c.add(&format!("{edge}│{SGR_RESET} {}{SGR_RESET} {edge}│", pad_styled(content, area_w)));
        };
        if wide {
            c.add(&format!("{edge}╭{rule}╮"));
        }
        if !d.headers_tab {
            let focused = d.editing_body();
            for (i, line) in d.body.view(area_w, area, focused).iter().enumerate() {
                // A click puts the cursor there; dragging on selects from it.
                let n = i as i64;
                c.hits.push(BoxHit {
                    row: c.lines.len() as i64,
                    x0: frame,
                    x1: frame + area_w - 1,
                    act: on_draft(move |d, col| {
                        d.stop = stop("body", 0);
                        d.body_nav = false;
                        d.body.click(n, col);
                    }),
                    drag: Some(on_draft(move |d, col| {
                        if d.stop.kind == "body" {
                            d.body.drag_to(n, col);
                        }
                    })),
                });
                framed_line(&mut c, line);
            }
            if wide {
                c.add(&format!("{edge}╰{rule}╯"));
            }
            let (status, caution) = d.body_status();
            let mut style = SGR_DIM.to_string();
            if caution {
                style = SGR_YELLOW.to_string();
            }
            c.add(&(style + &clip(&status, right_w) + SGR_RESET));
        } else {
            let name_w = min(32, area_w / 3);
            // Keep the focused header row in the window.
            if d.stop.kind.starts_with('h') && d.stop.kind != "hmode" && d.stop.kind != "hadd" {
                if d.stop.i < d.list_top {
                    d.list_top = d.stop.i;
                }
                if d.stop.i >= d.list_top + area {
                    d.list_top = d.stop.i - area + 1;
                }
            }
            d.list_top = max(0, min(d.list_top, max(0, d.headers.len() as i64 - area)));
            for i in d.list_top..d.list_top + area {
                let Some(h) = index(i, d.headers.len()).and_then(|at| d.headers.get(at)) else {
                    framed_line(&mut c, "");
                    continue;
                };
                let n = i;
                let on = |kind: &str| d.stop == stop(kind, n);
                let mut remove = format!("{SGR_DIM}×{SGR_RESET}");
                if on("hremove") {
                    remove = format!("{SGR_BOLD}{SGR_REV}×{SGR_RESET}");
                }
                c.hit(1, frame, frame + name_w - 1, on_draft(move |d, _| d.stop = stop("hname", n)));
                c.hit(
                    1,
                    frame + name_w + 1,
                    frame + area_w - 4,
                    on_draft(move |d, _| d.stop = stop("hvalue", n)),
                );
                c.hit(1, frame + area_w - 2, frame + area_w - 1, on_draft(move |d, _| d.remove_header(n)));
                let line = render_field(&h.name, "Name", on("hname"), name_w, SGR_UNDER)
                    + " "
                    + &render_field(&h.value, "Value", on("hvalue"), area_w - name_w - 4, SGR_UNDER)
                    + " "
                    + &remove;
                framed_line(&mut c, &line);
            }
            if wide {
                c.add(&format!("{edge}╰{rule}╯"));
            }
            c.add(
                &(SGR_DIM.to_string()
                    + &clip("Content-Length and Content-Encoding are managed by Jaca.", right_w)
                    + SGR_RESET),
            );
        }
        let right = c;

        // Put the columns in the box: side by side, or the form over the response.
        let place = |b: &mut PopupBox<EditorAct>, col: &FormColumn<EditorAct>, row: i64, x: i64| {
            for h in &col.hits {
                b.hits.push(BoxHit {
                    row: row + h.row,
                    x0: x + h.x0 + 2,
                    x1: x + h.x1 + 2,
                    act: h.act.clone(),
                    drag: h.drag.clone(),
                });
            }
        };
        let base = b.rows.len() as i64;
        if wide {
            place(&mut b, &left, base, 0);
            place(&mut b, &right, base, left_w + 3);
            let (blank_l, blank_r) =
                (" ".repeat(max(0, left_w) as usize), " ".repeat(max(0, right_w) as usize));
            for i in 0..max(left.lines.len(), right.lines.len()) {
                let l = left.lines.get(i).unwrap_or(&blank_l);
                let r = right.lines.get(i).unwrap_or(&blank_r);
                b.add(&format!("{l} {SGR_DIM}│{SGR_RESET} {r}"));
            }
        } else {
            place(&mut b, &left, base, 0);
            for l in &left.lines {
                b.add(l);
            }
            b.add("");
            let at_row = b.rows.len() as i64;
            place(&mut b, &right, at_row, 0);
            for r in &right.lines {
                b.add(r);
            }
        }
        b.add("");

        // The footer: Enabled, why it can't be saved yet, and Save.
        let mut enabled_style = TERTIARY_STYLE.to_string();
        if d.enabled {
            enabled_style = SGR_BOLD.to_string();
        }
        if at(d, "enabled") {
            enabled_style = format!("{SGR_BOLD}{SGR_UNDER}");
        }
        let enabled = toggle_switch(d.enabled, false) + " " + &enabled_style + "Enabled" + SGR_RESET;
        const SAVE: &str = "  Save  ";
        let reason = d.blocked();
        let mut save_style = badge_style(&COLOR_GREEN);
        if !reason.is_empty() {
            save_style = format!("{SGR_DIM}{SGR_UNDER}");
        } else if at(d, "save") {
            save_style = badge_style(&COLOR_GREEN) + SGR_UNDER;
        }
        let mut row = String::new();
        b.button(&mut row, &enabled, "", on_draft(|d, _| d.enabled = !d.enabled));
        let room = inner - cell_width(&strip_sgr(&enabled)) - SAVE.len() as i64;
        row.push_str(&format!(
            "{}{}{SGR_RESET}  ",
            *SGR_YELLOW,
            fit(&("   ".to_string() + &reason), room - 2)
        ));
        b.button(&mut row, SAVE, &save_style, act(|v| v.save_draft()));
        b.add(&row);
        b
    }
}
