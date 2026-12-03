//! Port of devices.go: the device picker, the Herdr context the plugin reads, and opening a
//! plugin pane in a new Herdr tab.

use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::rc::{Rc, Weak};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::*;

/// Device mirrors Device's wire format (Sources/Core/Devices/Device.swift).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Device {
    #[serde(rename = "id")]
    pub id: String,
    #[serde(rename = "platform")]
    pub platform: String,
    #[serde(rename = "model")]
    pub model: String,
    #[serde(rename = "state")]
    pub state: String,
}

impl Device {
    pub fn display_model(&self) -> String {
        // The emulator AVD name can carry adb's "\r\nOK" suffix; show the first line.
        let m = self.model.split('\n').next().unwrap_or("").trim();
        if m.is_empty() {
            return self.id.clone();
        }
        m.to_string()
    }

    /// platform_name and state_label match DevicePlatform.displayName and DeviceState.label.
    pub fn platform_name(&self) -> String {
        match self.platform.as_str() {
            "android" => "Android".to_string(),
            "iosSimulator" => "iOS Simulator".to_string(),
            "iosDevice" => "iOS Device".to_string(),
            "mac" => "macOS".to_string(),
            _ => self.platform.clone(),
        }
    }

    pub fn state_label(&self) -> String {
        match self.state.as_str() {
            "connected" => "Connected",
            "unauthorized" => "Unauthorized",
            "offline" => "Offline",
            "booted" => "Booted",
            "shutdown" => "Shutdown",
            _ => "Unknown",
        }
        .to_string()
    }

    pub fn is_ready(&self) -> bool {
        self.state == "connected" || self.state == "booted"
    }

    pub fn is_mac(&self) -> bool {
        self.platform == "mac"
    }
}

/// THIS_MAC is Device.thisMac: the app lists it on its own, after the devices jacad finds.
pub static THIS_MAC: LazyLock<Device> = LazyLock::new(|| Device {
    id: "mac".to_string(),
    platform: "mac".to_string(),
    model: "This Mac".to_string(),
    state: "connected".to_string(),
});

pub const DEVICES_TOPIC: &str = "devices.list";

/// SYNC_TIMEOUT bounds the calls the UI loop waits on, so a stalled jacad can't freeze the keys
/// for CALL_TIMEOUT; TEARDOWN_TIMEOUT bounds the ones made while leaving a stream or the pane.
pub const SYNC_TIMEOUT: Duration = Duration::from_secs(5);
pub const TEARDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// DeviceOption is one thing a ready device offers: its title, as in the app's device menu
/// (DeviceSidebarView.inspectMenu), the pane that does it and the name of the tab it opens in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceOption {
    pub title: String,
    pub entrypoint: String,
    pub tab: String,
}

/// options_for are the options of a device in a network inspection mode (MODE_AGENT or
/// MODE_MITM). Network inspection runs the in-process agent or the device proxy, which exist for
/// Android and the iOS Simulator only. This Mac has one option: its Chrome window.
pub fn options_for(d: &Device, mode: &str) -> Vec<DeviceOption> {
    let option = |title: &str, entrypoint: &str, tab: &str| DeviceOption {
        title: title.to_string(),
        entrypoint: entrypoint.to_string(),
        tab: tab.to_string(),
    };
    if d.platform == "mac" {
        return vec![option("Inspect Network (Chrome)", "network", "Jaca network - ")];
    }
    let mut options = vec![option("Start Logcat", "logs", "Jaca log - ")];
    if d.platform == "android" || d.platform == "iosSimulator" {
        // Named for how it captures, which the mode decides.
        let mut title = "Inspect Network (Agent HTTP)";
        if mode == MODE_MITM {
            title = "Inspect Network (MITM HTTP)";
        }
        options.push(option(title, "network", "Jaca network - "));
    }
    // Offered for every device, as in the app: where it can't be done jacad says so.
    options.push(option("Browse Database", "database", "Jaca database - "));
    options
}

/// DevicePicker lists devices, then the options of the chosen one. Choosing an option opens it
/// in a new Herdr tab (launch), or in this pane when there is no Herdr to open one.
pub struct DevicePicker {
    /// me is the picker itself, for the results that come back on the loop and for the back of
    /// a viewer opened in this pane.
    pub me: Weak<RefCell<DevicePicker>>,
    pub p: Pane,
    pub launch: bool,
    /// the network inspection mode, read once when the picker opens
    pub mode: String,

    pub devices: Vec<Device>,
    pub loaded: bool,
    pub selected: i64,

    /// set while the options step shows
    pub chosen: Option<Device>,
    pub option: i64,
    /// a tab is being opened
    pub launching: bool,
    /// why the last tab didn't open, as Herdr reported it
    pub err: String,

    /// the close button's columns on the second row, as last drawn
    pub close_x0: i64,
    pub close_x1: i64,
}

/// The zero picker (Go's `&devicePicker{}`), on a pane that has quit. Tests build it this way;
/// run_picker sets `me` and the live pane.
impl Default for DevicePicker {
    fn default() -> Self {
        DevicePicker {
            me: Weak::new(),
            p: Pane::quit_pane(),
            launch: false,
            mode: String::new(),
            devices: Vec::new(),
            loaded: false,
            selected: 0,
            chosen: None,
            option: 0,
            launching: false,
            err: String::new(),
            close_x0: 0,
            close_x1: 0,
        }
    }
}

/// run_devices_pane is the picker: j/k move, Enter chooses, Esc goes back a step, q quits.
pub fn run_devices_pane() -> i32 {
    run_picker(!env_or("HERDR_BIN_PATH", "").is_empty() || !env_or("HERDR_ENV", "").is_empty())
}

pub fn run_picker(launch: bool) -> i32 {
    let c = match dial() {
        Ok(c) => c,
        Err(err) => {
            eprintln!("jaca: {err}");
            return 1;
        }
    };
    if let Err(err) = c.subscribe(&[DEVICES_TOPIC]) {
        eprintln!("jaca: {err}");
        c.close();
        return 1;
    }
    let mode = fetch_mode(&c);
    let code = run_pane(Arc::clone(&c), |p| -> ScreenRef {
        new_screen(|me| DevicePicker { me, p: p.clone(), launch, mode, ..Default::default() })
    });
    c.close();
    code
}

/// fetch_mode reads the network inspection mode with network.mode. A jacad that doesn't answer,
/// or one from before the mode, captures with the agent, so that is the mode then.
pub fn fetch_mode(c: &Client) -> String {
    match c.call_timeout::<NetModeState>("network.mode", (), SYNC_TIMEOUT) {
        Ok(st) if st.mode == MODE_AGENT || st.mode == MODE_MITM => st.mode,
        _ => MODE_AGENT.to_string(),
    }
}

impl DevicePicker {
    pub fn fetch(&mut self) {
        if let Ok(list) = self.p.client().call_timeout::<Vec<Device>>("devices.list", (), SYNC_TIMEOUT) {
            self.set_devices(list);
        }
    }

    pub fn set_devices(&mut self, list: Vec<Device>) {
        let n = list.len() as i64;
        let mut list = list;
        list.push(THIS_MAC.clone());
        (self.devices, self.loaded) = (list, true);
        self.selected = clamp_index(self.selected, n);
    }

    pub fn move_(&mut self, by: i64) {
        if let Some(chosen) = &self.chosen {
            self.option = clamp_index(self.option + by, options_for(chosen, &self.mode).len() as i64);
            return;
        }
        self.selected = clamp_index(self.selected + by, self.devices.len() as i64);
    }

    pub fn confirm(&mut self) {
        let Some(dev) = self.chosen.clone() else {
            // Like the app's device row: only a ready device opens its options.
            if self.selected >= 0
                && let Some(dev) = self.devices.get(self.selected as usize)
                && dev.is_ready()
            {
                (self.chosen, self.option, self.err) = (Some(dev.clone()), 0, String::new());
            }
            return;
        };
        if self.launching {
            return;
        }
        let options = options_for(&dev, &self.mode);
        let Some(option) = options.get(clamp_index(self.option, options.len() as i64) as usize).cloned()
        else {
            return;
        };
        if !self.launch {
            // back reaches the picker through its Rc: the viewer calls it while the picker is
            // not borrowed.
            let back: Option<Back> = self.me.upgrade().map(|opener| -> Back {
                Rc::new(move || {
                    if let Ok(mut d) = opener.try_borrow_mut() {
                        d.back();
                    }
                })
            });
            match option.entrypoint.as_str() {
                "network" => self.p.set_screen(new_net_viewer(&self.p, dev, back)),
                "database" => self.p.set_screen(new_db_viewer(&self.p, dev, back)),
                _ => self.p.set_screen(new_log_viewer(&self.p, dev, back)),
            }
            return;
        }
        (self.launching, self.err) = (true, String::new());
        let me = self.me.clone();
        self.p.go(
            move || open_device_tab(&dev, &option),
            move |r| {
                with_mut(&me, |d: &mut DevicePicker| {
                    d.launching = false;
                    if let Err(err) = r {
                        d.err = err.to_string();
                        return;
                    }
                    d.p.set_quit();
                });
            },
        );
    }

    /// back returns from a viewer that ran in this pane. Device updates went to the viewer
    /// meanwhile.
    pub fn back(&mut self) {
        self.chosen = None;
        if let Some(me) = self.me.upgrade() {
            self.p.set_screen(me);
        }
        self.fetch();
    }

    /// frame is the picker's rows, at most rows of them: the close button at the top right, then
    /// the devices, or the chosen device's options.
    pub fn frame(&mut self, rows: i64, cols: i64) -> Vec<String> {
        let mut frame = self.frame_rows(rows, cols);
        frame.truncate(rows.max(0) as usize);
        frame
    }

    /// frame_rows is frame before it is cut to rows (Go's deferred cut).
    fn frame_rows(&mut self, rows: i64, cols: i64) -> Vec<String> {
        let mut frame: Vec<String> = Vec::new();
        if cols < 3 {
            // no room for a row's indent and one cell of it
            (self.close_x0, self.close_x1) = (0, 0);
            return frame;
        }

        let mut room = rows - 3;
        if !self.err.is_empty() {
            room -= 1;
        }
        room = room.max(1);
        // The close button at the top right, like Herdr's overlays: it goes back from the options.
        // It sits a row down and a cell in from the popup's border.
        let header = |d: &mut DevicePicker, text: &str, label: &str| -> String {
            (d.close_x0, d.close_x1) = (0, 0);
            let w = cols - label.len() as i64 - 1;
            if w < 0 {
                return format!("{SGR_BOLD}{}{SGR_RESET}", clip(text, cols));
            }
            (d.close_x0, d.close_x1) = (w + 1, w + label.len() as i64);
            format!("{SGR_BOLD}{}{SGR_RESET}{}", fit(text, w), close_button(label))
        };
        frame.push(String::new());
        room -= 1;
        if let Some(chosen) = self.chosen.clone() {
            frame.push(header(self, &sanitize(&chosen.display_model()), ESC_BACK));
            frame.push(String::new());
            if !self.err.is_empty() {
                frame.push(format!("{}{}{SGR_RESET}", *SGR_RED, fit(&sanitize(&self.err), cols)));
            }
            for (i, option) in options_for(&chosen, &self.mode).iter().enumerate() {
                let i = i as i64;
                if i >= room {
                    break;
                }
                frame.push(list_row(&clip(&option.title, (cols - 2).max(0)), i == self.option, cols));
            }
            return frame;
        }

        // No heading: the popup's border already carries the pane's title.
        frame.push(header(self, "", ESC_CLOSE));
        frame.push(String::new()); // a row between the button and the selected row's highlight
        if !self.loaded {
        } else if self.devices.is_empty() {
            frame.push(clip("No devices connected", cols));
        } else {
            // A row is the name, the platform and the state, inside the list's two-cell indent. A
            // narrow pane gives up the platform before the name goes under 10 cells.
            const PLATFORM_W: i64 = 14;
            const STATE_W: i64 = 12;
            let mut name_w = (cols / 2 - 4).max(10).min(cols - 2 - 2 - PLATFORM_W - 2 - STATE_W);
            let with_platform = name_w >= 10;
            if !with_platform {
                name_w = (cols / 2 - 4).max(10).min((cols - 2 - 2 - STATE_W).max(1)).min((cols - 2).max(0));
            }
            let start = list_window(self.selected, room);
            let mut i = start;
            while i < self.devices.len() as i64 && i < start + room {
                let Some(dev) = self.devices.get(i as usize) else { break };
                let mut row =
                    format!("{SGR_BOLD}{}{SGR_RESET}", fit(&sanitize(&dev.display_model()), name_w));
                if cols - 2 - name_w >= 2 {
                    row += "  ";
                }
                if with_platform {
                    row += &(fit(&dev.platform_name(), PLATFORM_W) + "  ");
                }
                let mut state = clip(&dev.state_label(), (cols - 2 - cell_width(&strip_sgr(&row))).max(0));
                if !dev.is_ready() {
                    state = format!("{SGR_DIM}{state}{SGR_RESET}");
                }
                frame.push(list_row(&(row + &state), i == self.selected, cols));
                i += 1;
            }
        }
        frame
    }
}

impl Screen for DevicePicker {
    fn handle_event(&mut self, ev: Event) {
        match ev.topic.as_str() {
            DEVICES_TOPIC => {
                if let Ok(list) = ev.decode::<Vec<Device>>() {
                    self.set_devices(list);
                }
            }
            "events.dropped" => {
                if let Ok(note) = ev.decode::<DroppedNote>()
                    && note.topic == DEVICES_TOPIC
                {
                    // The skipped update may have been the latest list: fetch it.
                    self.fetch();
                }
            }
            _ => {}
        }
    }

    fn handle_key(&mut self, k: &[u8]) -> bool {
        // A click on the close button is Esc.
        let mut k = k;
        if let Some(m) = parse_mouse(k) {
            if !m.press || m.button != 0 || m.y != 2 || m.x < self.close_x0 || m.x > self.close_x1 {
                return false;
            }
            k = &[0x1b];
        }
        if k.len() == 1 && (k[0] == b'q' || k[0] == 0x03) {
            return true;
        } else if is_esc(k) {
            // Back a step; from the device list, out of the pane (the popup closes).
            if self.chosen.is_none() {
                return true;
            }
            (self.chosen, self.err) = (None, String::new());
        } else if is_up(k) {
            self.move_(-1);
        } else if is_down(k) {
            self.move_(1);
        } else if is_enter(k) {
            self.confirm();
        }
        false
    }

    fn draw(&mut self) {
        let (rows, cols) = term_size();
        let frame = self.frame(rows, cols);
        paint_rows(&panel_frame(frame, rows, cols));
    }

    fn leave(&mut self, _wait: bool) {}
}

/// panel_frame fills a whole pane with the panel background, as the picker's popup shows it.
pub fn panel_frame(frame: Vec<String>, rows: i64, cols: i64) -> Vec<String> {
    let mut frame = frame;
    while (frame.len() as i64) < rows {
        frame.push(String::new());
    }
    for row in frame.iter_mut() {
        *row = on_panel(row, cols);
    }
    frame
}

/// DEVICE_ENV carries the chosen device (its wire JSON) from the picker to the logs pane.
pub const DEVICE_ENV: &str = "JACA_HERDR_DEVICE";

/// HerdrContext is the part of HERDR_PLUGIN_CONTEXT_JSON this plugin reads.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HerdrContext {
    #[serde(rename = "workspace_id")]
    pub workspace_id: String,
    #[serde(rename = "focused_pane_cwd")]
    pub focused_pane_cwd: String,
    #[serde(rename = "workspace_cwd")]
    pub workspace_cwd: String,
    #[serde(rename = "worktree")]
    pub worktree: Option<HerdrContextWorktree>,
}

/// HerdrContextWorktree is HerdrContext's worktree (an anonymous struct in Go).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HerdrContextWorktree {
    #[serde(rename = "checkout_path")]
    pub checkout_path: String,
    #[serde(rename = "repo_root")]
    pub repo_root: String,
}

pub fn read_herdr_context() -> HerdrContext {
    use std::os::unix::ffi::OsStringExt;
    // Go's os.Getenv keeps the raw bytes, and json.Unmarshal reads one U+FFFD per invalid byte.
    let raw = env_or_os("HERDR_PLUGIN_CONTEXT_JSON", "").into_vec();
    if raw.is_empty() {
        return HerdrContext::default();
    }
    parse_herdr_context(&raw)
}

/// parse_herdr_context decodes the context as Go's `_ = json.Unmarshal(raw, &ctx)` does: a
/// syntax error or a non-object leaves every field empty, and a field with a wrong type is
/// skipped while the other fields keep their values. The keys are read in document order, so
/// the last key that names a field wins. Go allocates the worktree for any non-null value and
/// clears it for a null.
pub fn parse_herdr_context(raw: impl AsRef<[u8]>) -> HerdrContext {
    let mut ctx = HerdrContext::default();
    let Some(GoJson::Object(entries)) = go_json_tree(raw.as_ref()) else {
        return ctx;
    };
    for (key, value) in &entries {
        if go_key_is(key, "workspace_id") {
            set_go_string(&mut ctx.workspace_id, value);
        } else if go_key_is(key, "focused_pane_cwd") {
            set_go_string(&mut ctx.focused_pane_cwd, value);
        } else if go_key_is(key, "workspace_cwd") {
            set_go_string(&mut ctx.workspace_cwd, value);
        } else if go_key_is(key, "worktree") {
            let Some(worktree) = set_go_pointer(&mut ctx.worktree, value) else { continue };
            let GoJson::Object(inner) = value else { continue };
            for (key, value) in inner {
                if go_key_is(key, "checkout_path") {
                    set_go_string(&mut worktree.checkout_path, value);
                } else if go_key_is(key, "repo_root") {
                    set_go_string(&mut worktree.repo_root, value);
                }
            }
        }
    }
    ctx
}

/// GoJson is a decoded JSON value with what a Go struct decode needs: object entries in
/// document order, and strings. Numbers, booleans and arrays are only checked for syntax, so a
/// number of any size is accepted, as in Go.
#[derive(Debug, Clone, PartialEq)]
enum GoJson {
    Null,
    Other,
    Str(String),
    Object(Vec<(String, GoJson)>),
}

/// GoFrame is an array or object that go_json_tree is in the middle of.
enum GoFrame {
    Array,
    Object(Vec<(String, GoJson)>, String),
}

/// GO_MAX_DEPTH is the nesting depth past which Go's scanner refuses the input.
const GO_MAX_DEPTH: usize = 10000;

/// go_json_tree parses data as json.Unmarshal does before it decodes anything: None for any
/// syntax error, which in Go leaves every field empty. A lone surrogate escape reads as U+FFFD,
/// and a byte that is not valid UTF-8 in a string reads as U+FFFD.
fn go_json_tree(data: &[u8]) -> Option<GoJson> {
    let mut p = GoParser { b: data, i: 0 };
    let mut stack: Vec<GoFrame> = Vec::new();
    loop {
        // Read the start of a value; an array or object that is not empty goes on the stack.
        p.skip_ws();
        let mut value = match p.peek()? {
            b'{' => {
                p.i += 1;
                p.skip_ws();
                if p.peek()? == b'}' {
                    p.i += 1;
                    GoJson::Object(Vec::new())
                } else {
                    let key = p.key()?;
                    stack.push(GoFrame::Object(Vec::new(), key));
                    if stack.len() > GO_MAX_DEPTH {
                        return None;
                    }
                    continue;
                }
            }
            b'[' => {
                p.i += 1;
                p.skip_ws();
                if p.peek()? == b']' {
                    p.i += 1;
                    GoJson::Other
                } else {
                    stack.push(GoFrame::Array);
                    if stack.len() > GO_MAX_DEPTH {
                        return None;
                    }
                    continue;
                }
            }
            b'"' => GoJson::Str(p.string()?),
            b't' => p.literal(b"true", GoJson::Other)?,
            b'f' => p.literal(b"false", GoJson::Other)?,
            b'n' => p.literal(b"null", GoJson::Null)?,
            b'-' | b'0'..=b'9' => p.number()?,
            _ => return None,
        };
        // Close every array and object the value completes.
        loop {
            p.skip_ws();
            match stack.pop() {
                None => return if p.i == p.b.len() { Some(value) } else { None },
                Some(GoFrame::Array) => match p.peek()? {
                    b',' => {
                        p.i += 1;
                        stack.push(GoFrame::Array);
                        break;
                    }
                    b']' => {
                        p.i += 1;
                        value = GoJson::Other;
                    }
                    _ => return None,
                },
                Some(GoFrame::Object(mut entries, key)) => {
                    entries.push((key, value));
                    match p.peek()? {
                        b',' => {
                            p.i += 1;
                            p.skip_ws();
                            let key = p.key()?;
                            stack.push(GoFrame::Object(entries, key));
                            break;
                        }
                        b'}' => {
                            p.i += 1;
                            value = GoJson::Object(entries);
                        }
                        _ => return None,
                    }
                }
            }
        }
    }
}

/// GoParser reads JSON text the way Go's scanner checks it.
struct GoParser<'a> {
    b: &'a [u8],
    i: usize,
}

impl GoParser<'_> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    /// key reads an object key and the colon after it.
    fn key(&mut self) -> Option<String> {
        if self.peek()? != b'"' {
            return None;
        }
        let key = self.string()?;
        self.skip_ws();
        if self.peek()? != b':' {
            return None;
        }
        self.i += 1;
        Some(key)
    }

    fn literal(&mut self, word: &[u8], value: GoJson) -> Option<GoJson> {
        if !self.b.get(self.i..)?.starts_with(word) {
            return None;
        }
        self.i += word.len();
        Some(value)
    }

    fn digits(&mut self) -> usize {
        let start = self.i;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.i += 1;
        }
        self.i - start
    }

    /// number checks a number's grammar; its value is not needed.
    fn number(&mut self) -> Option<GoJson> {
        if self.peek() == Some(b'-') {
            self.i += 1;
        }
        match self.peek()? {
            b'0' => self.i += 1,
            b'1'..=b'9' => {
                self.digits();
            }
            _ => return None,
        }
        if self.peek() == Some(b'.') {
            self.i += 1;
            if self.digits() == 0 {
                return None;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if self.digits() == 0 {
                return None;
            }
        }
        Some(GoJson::Other)
    }

    fn hex4(&mut self) -> Option<u32> {
        let text = std::str::from_utf8(self.b.get(self.i..self.i + 4)?).ok()?;
        if !text.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        self.i += 4;
        u32::from_str_radix(text, 16).ok()
    }

    /// string reads a string as Go unquotes it.
    fn string(&mut self) -> Option<String> {
        self.i += 1;
        let mut out = String::new();
        let mut raw_start = self.i;
        loop {
            let c = self.peek()?;
            if c != b'"' && c != b'\\' {
                if c < 0x20 {
                    return None;
                }
                self.i += 1;
                continue;
            }
            out.push_str(&go_utf8_lossy(&self.b[raw_start..self.i]));
            self.i += 1;
            if c == b'"' {
                return Some(out);
            }
            match self.peek()? {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'/' => out.push('/'),
                b'b' => out.push('\u{8}'),
                b'f' => out.push('\u{c}'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'u' => {
                    self.i += 1;
                    let r = self.hex4()?;
                    out.push(self.surrogate_tail(r));
                    raw_start = self.i;
                    continue;
                }
                _ => return None,
            }
            self.i += 1;
            raw_start = self.i;
        }
    }

    /// surrogate_tail turns the code unit r of a \u escape into a char. A high surrogate takes
    /// a low-surrogate \u escape that follows it; any other surrogate reads as U+FFFD, and the
    /// escape after it is left to be read on its own, as in Go.
    fn surrogate_tail(&mut self, r: u32) -> char {
        if !(0xD800..0xE000).contains(&r) {
            return char::from_u32(r).unwrap_or('\u{FFFD}');
        }
        if r < 0xDC00 && self.b.get(self.i..self.i + 2) == Some(b"\\u") {
            let save = self.i;
            self.i += 2;
            if let Some(low) = self.hex4()
                && (0xDC00..0xE000).contains(&low)
            {
                return char::from_u32(0x10000 + ((r - 0xD800) << 10) + (low - 0xDC00)).unwrap_or('\u{FFFD}');
            }
            self.i = save;
        }
        '\u{FFFD}'
    }
}

/// go_key_is says if an object key names field (an ASCII name) under Go's key matching: an
/// ASCII letter matches either case, and 'ſ' (U+017F) and the Kelvin sign (U+212A) fold to
/// 'S' and 'K'.
fn go_key_is(key: &str, field: &str) -> bool {
    let fold = |c: char| match c {
        '\u{17F}' => 'S',
        '\u{212A}' => 'K',
        c => c.to_ascii_uppercase(),
    };
    key.chars().map(fold).eq(field.chars().map(|c| c.to_ascii_uppercase()))
}

/// set_go_string sets a string field only from a JSON string; null and other types leave it.
fn set_go_string(field: &mut String, value: &GoJson) {
    if let GoJson::Str(s) = value {
        *field = s.clone();
    }
}

/// set_go_pointer decodes into a Go pointer field: a null clears it, and any other value
/// allocates it (Go does so before it checks the value's type). It returns the pointee to
/// decode an object into.
fn set_go_pointer<'a, T: Default>(field: &'a mut Option<T>, value: &GoJson) -> Option<&'a mut T> {
    if *value == GoJson::Null {
        *field = None;
        return None;
    }
    Some(field.get_or_insert_with(Default::default))
}

pub fn env_or(name: &str, fallback: &str) -> String {
    match std::env::var_os(name) {
        Some(v) if !v.is_empty() => v.to_string_lossy().into_owned(),
        _ => fallback.to_string(),
    }
}

/// env_or_os is env_or with the raw bytes of the value, as Go's os.Getenv returns them.
pub fn env_or_os(name: &str, fallback: &str) -> OsString {
    match std::env::var_os(name) {
        Some(v) if !v.is_empty() => v,
        _ => fallback.into(),
    }
}

/// herdr_program is the program exec.Command runs for name: a name with no slash is looked up
/// in $PATH first (exec.LookPath), and the error is the text Go's exec.Error gives.
pub fn herdr_program(name: &OsStr) -> Result<std::path::PathBuf, String> {
    use std::os::unix::ffi::OsStrExt;
    if name.is_empty() || name.as_bytes().contains(&b'/') {
        return Ok(name.into());
    }
    go_look_path(&name.to_string_lossy())
}

/// open_device_tab opens an option's pane for d in a new Herdr tab named after the device.
pub fn open_device_tab(d: &Device, option: &DeviceOption) -> Res<()> {
    let raw = marshal(d)?;
    open_tab(&option.entrypoint, &(option.tab.clone() + &d.display_model()), &[format!("{DEVICE_ENV}={raw}")])
}

/// open_tab opens one of the plugin's panes in a new Herdr tab called name, in the workspace the
/// picker was opened from, and has the tab focused once the picker has exited. env are the
/// NAME=value pairs the pane is started with.
pub fn open_tab(entrypoint: &str, name: &str, env: &[String]) -> Res<()> {
    let herdr = env_or_os("HERDR_BIN_PATH", "herdr");
    let mut args: Vec<OsString> = vec![
        "plugin".into(),
        "pane".into(),
        "open".into(),
        "--plugin".into(),
        env_or_os("HERDR_PLUGIN_ID", "dev.srsouza.jaca"),
        "--entrypoint".into(),
        entrypoint.into(),
        "--placement".into(),
        "tab".into(),
        "--focus".into(),
    ];
    for pair in env {
        args.push("--env".into());
        args.push(pair.into());
    }
    // A plugin pane gets the context JSON; a popup opened by a custom keybinding gets the id alone.
    let ws = env_or_os("HERDR_ACTIVE_WORKSPACE_ID", &read_herdr_context().workspace_id);
    if !ws.is_empty() {
        args.push("--workspace".into());
        args.push(ws);
    }
    let (out, err) = herdr_combined_output(&herdr, &args);

    let reply = parse_open_tab_reply(&out);
    if let Some(message) = &reply.error
        && !message.is_empty()
    {
        return Err(message.clone().into());
    }
    if let Some(err) = err {
        // Go keeps the raw bytes; its cell count reads one U+FFFD per invalid byte.
        let trimmed = go_utf8_lossy(&out);
        let text = trimmed.trim().split('\n').next().unwrap_or("").trim();
        if !text.is_empty() {
            return Err(text.into());
        }
        return Err(err);
    }
    let tab = reply.tab_id;
    if !tab.is_empty() {
        // The tab is open either way; the name tells it apart from the other tabs.
        if let Ok(program) = herdr_program(&herdr) {
            let _ = quiet_command(&program).args(["tab", "rename", &tab, name]).status();
        }
        focus_tab_after_exit(&tab);
    }
    Ok(())
}

/// OpenTabReply is the part of herdr's `plugin pane open` reply that open_tab reads: the
/// error's message (None when the reply has no error) and result.plugin_pane.pane.tab_id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenTabReply {
    pub error: Option<String>,
    pub tab_id: String,
}

/// parse_open_tab_reply decodes herdr's reply as Go's `_ = json.Unmarshal(out, &reply)` does: a
/// syntax error leaves the reply empty, a field with a wrong type is skipped while the other
/// fields keep their values, and the error is set for any non-null value.
pub fn parse_open_tab_reply(out: &[u8]) -> OpenTabReply {
    let mut reply = OpenTabReply::default();
    let Some(GoJson::Object(entries)) = go_json_tree(out) else {
        return reply;
    };
    let object = |v: &GoJson| match v {
        GoJson::Object(entries) => entries.clone(),
        _ => Vec::new(),
    };
    for (key, value) in &entries {
        if go_key_is(key, "error") {
            let Some(message) = set_go_pointer(&mut reply.error, value) else { continue };
            for (key, value) in object(value) {
                if go_key_is(&key, "message") {
                    set_go_string(message, &value);
                }
            }
        } else if go_key_is(key, "result") {
            for (key, value) in object(value) {
                if !go_key_is(&key, "plugin_pane") {
                    continue;
                }
                for (key, value) in object(&value) {
                    if !go_key_is(&key, "pane") {
                        continue;
                    }
                    for (key, value) in object(&value) {
                        if go_key_is(&key, "tab_id") {
                            set_go_string(&mut reply.tab_id, &value);
                        }
                    }
                }
            }
        }
    }
    reply
}

/// quiet_command is exec.Command as Go runs it: no stdin, and output that goes nowhere.
fn quiet_command(name: &std::path::Path) -> Command {
    let mut cmd = Command::new(name);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    cmd
}

/// herdr_exec_start_error is the error Go's cmd.Start gives when the program cannot start: a
/// *PathError that reads "fork/exec <path>: <errno text>".
pub fn herdr_exec_start_error(program: &std::path::Path, e: &std::io::Error) -> String {
    format!("fork/exec {}: {}", program.display(), crate::rpc::go_errno_text(e))
}

/// herdr_combined_output is Go's CombinedOutput: stdout and stderr in one stream, as written,
/// and the error the run ended with (exec's text for an exit status).
pub(crate) fn herdr_combined_output(name: &OsStr, args: &[OsString]) -> (Vec<u8>, Option<AnyError>) {
    let program = match herdr_program(name) {
        Ok(program) => program,
        Err(text) => return (Vec::new(), Some(text.into())),
    };
    let (mut reader, writer) = match std::io::pipe() {
        Ok(pair) => pair,
        Err(e) => return (Vec::new(), Some(e.into())),
    };
    let writer2 = match writer.try_clone() {
        Ok(w) => w,
        Err(e) => return (Vec::new(), Some(e.into())),
    };
    let mut cmd = Command::new(&program);
    cmd.args(args).stdin(Stdio::null()).stdout(writer).stderr(writer2);
    let child = cmd.spawn();
    drop(cmd); // closes this side's ends of the pipe, so the read ends with the child
    let mut child = match child {
        Ok(child) => child,
        Err(e) => {
            return (Vec::new(), Some(herdr_exec_start_error(&program, &e).into()));
        }
    };
    let mut out = Vec::new();
    let _ = reader.read_to_end(&mut out);
    match child.wait() {
        Ok(status) if status.success() => (out, None),
        Ok(status) => (out, Some(exit_status_text(&status).into())),
        Err(e) => (out, Some(e.into())),
    }
}

unsafe extern "C" {
    fn setsid() -> i32;
    fn kill(pid: i32, sig: i32) -> i32;
}

/// focus_tab_after_exit starts a detached copy of this binary that focuses tab once this process
/// is gone. A popup is modal and Herdr puts the focus back where it was when the popup closes, so
/// the --focus given while it is still open doesn't last.
pub fn focus_tab_after_exit(tab: &str) {
    let Ok(self_) = std::env::current_exe() else { return };
    let pid = std::process::id();
    let mut cmd = Command::new(self_);
    cmd.args(["focus-tab", tab, &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: setsid is async-signal-safe, so it may run between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            setsid(); // outlives the popup's terminal
            Ok(())
        });
    }
    let _ = cmd.spawn();
}

/// focus_tab_when_gone waits (up to 5s) for process pid to exit, then focuses tab.
pub fn focus_tab_when_gone(tab: &std::ffi::OsStr, pid: i64) -> i32 {
    let alive = |pid: i64| match i32::try_from(pid) {
        // SAFETY: kill with signal 0 only checks that the process exists.
        Ok(pid) => (unsafe { kill(pid, 0) }) == 0,
        Err(_) => false,
    };
    let mut i = 0;
    while i < 100 && alive(pid) {
        std::thread::sleep(Duration::from_millis(50));
        i += 1;
    }
    // Herdr restores the previous focus as it closes the popup; give it a moment to finish.
    std::thread::sleep(Duration::from_millis(150));
    let Ok(program) = herdr_program(&env_or_os("HERDR_BIN_PATH", "herdr")) else {
        return 1;
    };
    match quiet_command(&program).args(["tab", "focus"]).arg(tab).status() {
        Ok(status) if status.success() => 0,
        _ => 1,
    }
}
