//! Port of net.go: the network viewer (the app's network tab for the in-process agent), its
//! detail pane, toolbar and attach banner, and the installed-apps picker.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::*;

/// NetAct is what a click, a menu item or a button does in the network viewer: Go's `func()`
/// that captures the viewer, given the viewer when it runs. Clone it out before calling it:
/// `let act = item.act.clone(); act(self);`.
pub type NetAct = Rc<dyn Fn(&mut NetViewer)>;

/// NetColAct is a NetAct that is told the clicked column (Go's `func(col int)` of a boxHit).
pub type NetColAct = Rc<dyn Fn(&mut NetViewer, i64)>;

/// NetBodiesThen is what fetch_bodies runs with the bodies (Go's `then func(*netBodies)`): the
/// viewer and a copy of the bodies, None when there are none.
pub type NetBodiesThen = Option<Box<dyn FnOnce(&mut NetViewer, Option<NetBodies>)>>;

/// What the keys act on in the network viewer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NetFocus {
    /// the request list (and the detail beside it)
    #[default]
    NetList,
    /// the filter field
    NetSearch,
    /// the installed-apps list
    NetApps,
    /// the request's right-click menu
    NetMenu,
    /// the keys popup
    NetHelp,
    /// the overrides popup (overridesui.rs)
    NetOverrides,
    /// the override editor (overridesui.rs)
    NetEditor,
}

/// The detail tabs, as in the app's NetworkDetailView.
pub const NET_TABS: &[&str] = &["Overview", "Headers", "Request", "Response", "Timing"];

pub const TAB_OVERVIEW: i64 = 0;
pub const TAB_HEADERS: i64 = 1;
pub const TAB_REQUEST: i64 = 2;
pub const TAB_RESPONSE: i64 = 3;
pub const TAB_TIMING: i64 = 4;

/// NetBodies is a request's bodies as fetched with network.body.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetBodies {
    #[serde(rename = "request", serialize_with = "go_bytes_out", deserialize_with = "go_bytes_in")]
    pub request: Vec<u8>,
    #[serde(rename = "response", serialize_with = "go_bytes_out", deserialize_with = "go_bytes_in")]
    pub response: Vec<u8>,
}

/// go_bytes_out writes bytes as encoding/json writes a []byte: base64 text (null for none).
fn go_bytes_out<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
    use base64::Engine;
    if bytes.is_empty() {
        return s.serialize_none();
    }
    s.serialize_str(&base64::engine::general_purpose::STANDARD.encode(bytes))
}

/// GoBytes is a []byte on the wire: base64 text, or an array of byte numbers.
#[derive(Deserialize)]
#[serde(untagged)]
enum GoBytes {
    Text(String),
    // A null element is 0, as encoding/json leaves it at its zero value.
    Numbers(Vec<Option<u8>>),
}

/// go_bytes_in reads a []byte as encoding/json does: base64 text, its line breaks skipped, an
/// array of numbers 0-255 (one per byte), and null for none.
fn go_bytes_in<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
    match Option::<GoBytes>::deserialize(d)? {
        None => Ok(Vec::new()),
        Some(GoBytes::Text(text)) => go_std_decode(&text).map_err(serde::de::Error::custom),
        Some(GoBytes::Numbers(bytes)) => Ok(bytes.into_iter().map(|b| b.unwrap_or(0)).collect()),
    }
}

/// GO_STD decodes as Go's base64.StdEncoding: padding required, and non-zero trailing bits in
/// the last symbol dropped (Go's encoding is not Strict).
const GO_STD: base64::engine::GeneralPurpose = base64::engine::GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    base64::engine::GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
);

/// go_std_decode is Go's base64.StdEncoding.DecodeString: it skips '\r' and '\n'.
pub fn go_std_decode(text: &str) -> Result<Vec<u8>, base64::DecodeError> {
    use base64::Engine;
    let text: String = text.chars().filter(|c| *c != '\r' && *c != '\n').collect();
    GO_STD.decode(text)
}

/// equal_fold is Go's strings.EqualFold: the strings are equal under Unicode simple case
/// folding, compared char by char.
pub fn equal_fold(a: &str, b: &str) -> bool {
    let (mut a, mut b) = (a.chars(), b.chars());
    loop {
        match (a.next(), b.next()) {
            (None, None) => return true,
            (Some(x), Some(y)) if fold_same(x, y) => {}
            _ => return false,
        }
    }
}

/// fold_same tells if two chars are in the same simple-fold orbit (Go's unicode.SimpleFold).
fn fold_same(x: char, y: char) -> bool {
    if x == y {
        return true;
    }
    if x.is_ascii() && y.is_ascii() {
        return x.eq_ignore_ascii_case(&y);
    }
    if let Some(orbit) = GO_FOLD_ORBITS.iter().find(|o| o.contains(&x) || o.contains(&y)) {
        return orbit.contains(&x) && orbit.contains(&y);
    }
    // U+0131 (dotless i) folds to nothing in Go, though its uppercase is 'I'.
    if x == '\u{131}' || y == '\u{131}' {
        return false;
    }
    simple_orbit(x).contains(&y)
}

/// simple_orbit is the chars reached from c by single-char lowercase and uppercase mappings.
fn simple_orbit(c: char) -> Vec<char> {
    fn single(mut it: impl Iterator<Item = char>) -> Option<char> {
        let first = it.next()?;
        it.next().is_none().then_some(first)
    }
    let (mut orbit, mut todo) = (Vec::new(), vec![c]);
    while let Some(x) = todo.pop() {
        if orbit.contains(&x) {
            continue;
        }
        orbit.push(x);
        todo.extend(single(x.to_lowercase()).into_iter().chain(single(x.to_uppercase())));
    }
    orbit
}

/// GO_FOLD_ORBITS are the simple-fold orbits of Go's unicode tables that single-char lowercase
/// and uppercase mappings do not reach in full.
const GO_FOLD_ORBITS: &[&[char]] = &[
    &['\u{004B}', '\u{006B}', '\u{212A}'],
    &['\u{0053}', '\u{0073}', '\u{017F}'],
    &['\u{00C5}', '\u{00E5}', '\u{212B}'],
    &['\u{00DF}', '\u{1E9E}'],
    &['\u{01C4}', '\u{01C5}', '\u{01C6}'],
    &['\u{01C7}', '\u{01C8}', '\u{01C9}'],
    &['\u{01CA}', '\u{01CB}', '\u{01CC}'],
    &['\u{01F1}', '\u{01F2}', '\u{01F3}'],
    &['\u{0345}', '\u{0399}', '\u{03B9}', '\u{1FBE}'],
    &['\u{0390}', '\u{1FD3}'],
    &['\u{0392}', '\u{03B2}', '\u{03D0}'],
    &['\u{0395}', '\u{03B5}', '\u{03F5}'],
    &['\u{0398}', '\u{03B8}', '\u{03D1}', '\u{03F4}'],
    &['\u{039A}', '\u{03BA}', '\u{03F0}'],
    &['\u{00B5}', '\u{039C}', '\u{03BC}'],
    &['\u{03A0}', '\u{03C0}', '\u{03D6}'],
    &['\u{03A1}', '\u{03C1}', '\u{03F1}'],
    &['\u{03A3}', '\u{03C2}', '\u{03C3}'],
    &['\u{03A6}', '\u{03C6}', '\u{03D5}'],
    &['\u{03A9}', '\u{03C9}', '\u{2126}'],
    &['\u{03B0}', '\u{1FE3}'],
    &['\u{0412}', '\u{0432}', '\u{1C80}'],
    &['\u{0414}', '\u{0434}', '\u{1C81}'],
    &['\u{041E}', '\u{043E}', '\u{1C82}'],
    &['\u{0421}', '\u{0441}', '\u{1C83}'],
    &['\u{0422}', '\u{0442}', '\u{1C84}', '\u{1C85}'],
    &['\u{042A}', '\u{044A}', '\u{1C86}'],
    &['\u{0462}', '\u{0463}', '\u{1C87}'],
    &['\u{1E60}', '\u{1E61}', '\u{1E9B}'],
    &['\u{1F80}', '\u{1F88}'],
    &['\u{1F81}', '\u{1F89}'],
    &['\u{1F82}', '\u{1F8A}'],
    &['\u{1F83}', '\u{1F8B}'],
    &['\u{1F84}', '\u{1F8C}'],
    &['\u{1F85}', '\u{1F8D}'],
    &['\u{1F86}', '\u{1F8E}'],
    &['\u{1F87}', '\u{1F8F}'],
    &['\u{1F90}', '\u{1F98}'],
    &['\u{1F91}', '\u{1F99}'],
    &['\u{1F92}', '\u{1F9A}'],
    &['\u{1F93}', '\u{1F9B}'],
    &['\u{1F94}', '\u{1F9C}'],
    &['\u{1F95}', '\u{1F9D}'],
    &['\u{1F96}', '\u{1F9E}'],
    &['\u{1F97}', '\u{1F9F}'],
    &['\u{1FA0}', '\u{1FA8}'],
    &['\u{1FA1}', '\u{1FA9}'],
    &['\u{1FA2}', '\u{1FAA}'],
    &['\u{1FA3}', '\u{1FAB}'],
    &['\u{1FA4}', '\u{1FAC}'],
    &['\u{1FA5}', '\u{1FAD}'],
    &['\u{1FA6}', '\u{1FAE}'],
    &['\u{1FA7}', '\u{1FAF}'],
    &['\u{1FB3}', '\u{1FBC}'],
    &['\u{1FC3}', '\u{1FCC}'],
    &['\u{1FF3}', '\u{1FFC}'],
    &['\u{1C88}', '\u{A64A}', '\u{A64B}'],
    &['\u{FB05}', '\u{FB06}'],
];

/// NetViewer is the app's network tab for the in-process agent (NetworkSessionView): the capture
/// of one app's requests, a detail pane beside the list, and the response overrides.
///
/// Default is Go's zero netViewer, on a pane that has quit (Go's nil pane), so it can be built
/// with `..Default::default()` the way Go builds it with a struct literal.
pub struct NetViewer {
    /// The viewer itself, for results that arrive on the loop later.
    pub me: Weak<RefCell<NetViewer>>,
    /// "Copied"
    pub snack: Snackbar,
    pub p: Pane,
    pub device: Device,
    /// returns to the picker when the viewer runs in its pane; None in a tab
    pub back: Option<Back>,
    pub left: bool,

    /// the capture's id in jacad
    pub id: String,
    pub opened: bool,
    /// the network inspection mode (MODE_AGENT or MODE_MITM), as jacad last reported it
    pub mode: String,
    /// The app's "Re-attach to iOS Simulator apps automatically" setting, as last read or set
    /// here. jacad reads it each time it decides whether to relaunch.
    pub auto_reattach: bool,
    pub state: NetState,
    /// why the last call failed, as jacad reported it
    pub err: String,
    /// where the last export went
    pub saved: String,

    pub txns: Vec<NetTransaction>,
    /// transaction id -> position in txns
    pub index: HashMap<String, i64>,
    /// positions in txns the filter keeps, in arrival order
    pub visible: Vec<i64>,
    /// a network.clear is in flight: updates published before it are dropped
    pub clearing: bool,

    pub filter: TextInput,
    /// the selected request (the cursor), "" for none
    pub selected_id: String,
    /// where a Shift selection started: every request from here to the cursor is selected
    pub anchor_id: String,
    /// the first visible request drawn
    pub top: i64,
    /// the list was scrolled by hand, so it no longer follows new requests
    pub scrolled: bool,

    /// the detail pane is open
    pub detail: bool,
    /// and has the keys: they scroll it and switch its tabs, and Esc goes back to the list
    pub detail_focus: bool,
    pub tab: i64,
    /// by transaction id; absent while not fetched
    pub bodies: HashMap<String, NetBodies>,
    /// the bodies were fetched after the request finished
    pub body_final: HashMap<String, bool>,
    pub fetching: HashMap<String, bool>,
    /// how many times the list was cleared, to drop replies from before a clear
    pub clears: i64,
    /// requests deleted from the list here (jacad still holds them)
    pub removed: HashMap<String, bool>,

    // The time range selected on the timeline; the list shows the requests that overlap it.
    pub range_set: bool,
    pub range_from: GoTime,
    pub range_to: GoTime,
    /// a drag on the timeline is in progress,
    pub dragging: bool,
    /// between these columns (1-based)
    pub drag_from: i64,
    pub drag_to: i64,
    /// the timeline as last drawn: its first screen row (0 when hidden),
    pub timeline_top: i64,
    /// its width,
    pub timeline_cols: i64,
    /// and the column of its clear button (0 when hidden)
    pub clear_x: i64,

    pub focus: NetFocus,
    pub hits: Vec<Hit<NetAct>>,
    pub menu: Option<PopupMenu<NetAct>>,
    pub apps: AppPicker,

    /// the selected row of the capture chooser
    pub chooser_row: i64,
    /// its rows as last drawn: x0..x1 are the first and last screen row of each
    pub chooser_hits: Vec<Hit<()>>,

    pub setup: SetupBanner,

    pub overrides: OverridesState,
    pub rules: RuleSet,
    /// by rule id: the earlier rule that always wins over it
    pub shadowed: HashMap<String, OverrideRule>,
    pub ovui: OverridesUi,

    // The pane as last drawn, for the mouse.
    pub list_top: i64,
    pub list_rows: i64,
    pub list_w: i64,
    /// Go's embedded detailContent.
    pub detail_content: DetailContent<NetAct>,
    pub tab_hits: Vec<Hit<NetAct>>,
    pub close_x0: i64,
    pub close_x1: i64,
    /// the banner's buttons: a screen row (1-based) and its columns
    pub banner_hits: Vec<BoxHit<NetColAct>>,
    pub help_x0: i64,
    pub help_x1: i64,
}

impl Default for NetViewer {
    fn default() -> Self {
        NetViewer {
            me: Weak::new(),
            snack: Default::default(),
            p: Pane::quit_pane(),
            device: Default::default(),
            back: None,
            left: false,
            id: String::new(),
            opened: false,
            mode: String::new(),
            auto_reattach: false,
            state: Default::default(),
            err: String::new(),
            saved: String::new(),
            txns: Vec::new(),
            index: HashMap::new(),
            visible: Vec::new(),
            clearing: false,
            filter: Default::default(),
            selected_id: String::new(),
            anchor_id: String::new(),
            top: 0,
            scrolled: false,
            detail: false,
            detail_focus: false,
            tab: 0,
            bodies: HashMap::new(),
            body_final: HashMap::new(),
            fetching: HashMap::new(),
            clears: 0,
            removed: HashMap::new(),
            range_set: false,
            range_from: go_zero_time(),
            range_to: go_zero_time(),
            dragging: false,
            drag_from: 0,
            drag_to: 0,
            timeline_top: 0,
            timeline_cols: 0,
            clear_x: 0,
            focus: NetFocus::NetList,
            hits: Vec::new(),
            menu: None,
            apps: Default::default(),
            chooser_row: 0,
            chooser_hits: Vec::new(),
            setup: Default::default(),
            overrides: Default::default(),
            rules: Default::default(),
            shadowed: HashMap::new(),
            ovui: Default::default(),
            list_top: 0,
            list_rows: 0,
            list_w: 0,
            detail_content: Default::default(),
            tab_hits: Vec::new(),
            close_x0: 0,
            close_x1: 0,
            banner_hits: Vec::new(),
            help_x0: 0,
            help_x1: 0,
        }
    }
}

/// env_device is the device in DEVICE_ENV. os.Getenv keeps the bytes as they are, and
/// json.Unmarshal reads invalid UTF-8 in them as U+FFFD.
fn env_device() -> Res<Device> {
    use std::os::unix::ffi::OsStrExt;
    let raw = std::env::var_os(DEVICE_ENV).unwrap_or_default();
    crate::support::unmarshal_bytes(raw.as_bytes())
}

/// run_network_pane is the viewer for the device the picker passed in DEVICE_ENV. Opened without
/// one, it shows the picker first.
pub fn run_network_pane() -> i32 {
    let d = match env_device() {
        Ok(d) if !d.id.is_empty() => d,
        _ => return run_picker(false),
    };
    let c = match dial() {
        Ok(c) => c,
        Err(err) => {
            eprintln!("jaca: {err}");
            return 1;
        }
    };
    let closer = Arc::clone(&c);
    std::thread::spawn(send_right_clicks_to_pane);
    let code = run_pane(c, |p| new_net_viewer(p, d, None));
    closer.close();
    code
}

/// new_net_viewer builds the viewer on p and opens its capture.
pub fn new_net_viewer(p: &Pane, d: Device, back: Option<Back>) -> Rc<RefCell<NetViewer>> {
    let v = new_screen(|me| NetViewer {
        me,
        p: p.clone(),
        device: d,
        back,
        id: new_uuid(),
        mode: MODE_AGENT.to_string(),
        ..Default::default()
    });
    v.borrow().open();
    v
}

/// close_remote_on is close_remote over a client, for the places Go ran it in a goroutine
/// (`go v.closeRemote()`): a thread can't reach the viewer.
fn close_remote_on(c: &Client, id: &str, topics: &[String]) {
    let _ = c.call_timeout::<Ignore>(
        "events.unsubscribe",
        serde_json::json!({ "topics": topics }),
        TEARDOWN_TIMEOUT,
    );
    let _ = c.call_timeout::<Ignore>("network.close", serde_json::json!({ "id": id }), TEARDOWN_TIMEOUT);
}

/// NetOpenInfo is network.open's reply: the capture's state.
#[derive(Default, Deserialize)]
#[serde(default)]
struct NetOpenInfo {
    #[serde(rename = "state")]
    state: NetState,
}

/// NetOpenResult is what open's work read from jacad, for the viewer to take on the loop.
struct NetOpenResult {
    err: Option<String>,
    created: bool,
    state: NetState,
    txns: Vec<NetTransaction>,
    ov: OverridesState,
    mode: String,
    auto: String,
}

/// NetOpenFate tells open's work and its result apart from a pane that quit: when the result can
/// no longer reach the viewer, whichever of the two finishes last closes the capture (Go's
/// `if !delivered { v.closeRemote() }`).
#[derive(Default)]
struct NetOpenFate {
    work_done: bool,
    dropped: bool,
}

/// NetOpenGuard rides in open's result closure. Dropped without having run (the pane quit), it
/// closes the capture once network.open has returned.
struct NetOpenGuard {
    fate: Arc<std::sync::Mutex<NetOpenFate>>,
    c: Arc<Client>,
    id: String,
    topics: Vec<String>,
    armed: bool,
}

impl Drop for NetOpenGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let close = {
            let mut fate = lock(&self.fate);
            fate.dropped = true;
            fate.work_done
        };
        if close {
            let (c, id, topics) = (Arc::clone(&self.c), self.id.clone(), self.topics.clone());
            std::thread::spawn(move || close_remote_on(&c, &id, &topics));
        }
    }
}

impl NetViewer {
    pub fn topics(&self) -> Vec<String> {
        vec![
            format!("net.txns.{}", self.id),
            format!("net.state.{}", self.id),
            "overrides.state".to_string(),
            "network.mode".to_string(),
        ]
    }

    /// set_mode takes a mode jacad reported. A name this client doesn't know leaves the mode as it
    /// was.
    pub fn set_mode(&mut self, st: &NetModeState) {
        if st.mode == MODE_AGENT || st.mode == MODE_MITM {
            self.mode = st.mode.clone();
        }
    }

    /// refetch_mode reads the mode again, after updates of its topic were skipped.
    pub fn refetch_mode(&self) {
        let c = self.p.client();
        let me = self.me.clone();
        self.p.go(
            move || c.call_timeout::<NetModeState>("network.mode", (), SYNC_TIMEOUT),
            move |r| {
                if let Ok(st) = r {
                    with_mut(&me, |v| v.set_mode(&st));
                }
            },
        );
    }

    /// go_close_remote is Go's `go v.closeRemote()`: the capture is closed off the loop.
    fn go_close_remote(&self) {
        let (c, id, topics) = (self.p.client(), self.id.clone(), self.topics());
        std::thread::spawn(move || close_remote_on(&c, &id, &topics));
    }

    /// open subscribes, then opens the capture stopped (starting can relaunch the user's app, so
    /// that waits for the app to be chosen) and reads what it already holds.
    pub fn open(&self) {
        let (id, d, topics) = (self.id.clone(), self.device.clone(), self.topics());
        let c = self.p.client();
        let fate = Arc::new(std::sync::Mutex::new(NetOpenFate::default()));
        let mut guard = NetOpenGuard {
            fate: Arc::clone(&fate),
            c: Arc::clone(&c),
            id: id.clone(),
            topics: topics.clone(),
            armed: true,
        };
        let me = self.me.clone();
        let work = move || {
            let mut info = NetOpenInfo::default();
            let mut txns: Vec<NetTransaction> = Vec::new();
            let mut ov = OverridesState::default();
            let names: Vec<&str> = topics.iter().map(String::as_str).collect();
            let mut err: Option<String> = c.subscribe(&names).err().map(|e| e.to_string());
            let mut created = false;
            if err.is_none() {
                // The app may have edited the rule library in its own process meanwhile.
                let _ = c.call_timeout::<Ignore>("overrides.reload", (), SYNC_TIMEOUT);
                let mut params = serde_json::Map::new();
                params.insert("id".into(), serde_json::json!(id));
                params.insert("device".into(), serde_json::to_value(&d).unwrap_or_default());
                params.insert("autoStart".into(), serde_json::json!(false));
                if d.is_mac() {
                    // This Mac has nothing to choose: its capture opens the Chrome window at once.
                    params.insert("sourceID".into(), serde_json::json!("browser"));
                    params.insert("autoStart".into(), serde_json::json!(true));
                }
                match c.call::<NetOpenInfo>("network.open", params) {
                    Ok(got) => {
                        info = got;
                        created = true;
                    }
                    Err(e) => err = Some(e.to_string()),
                }
            }
            if created {
                // As in Go, a reply with a field of the wrong type still gives the requests it
                // decoded, next to the error.
                match c.call_raw(
                    "network.transactions",
                    serde_json::json!({ "id": id }),
                    Duration::from_secs(60),
                ) {
                    Ok(Some(raw)) => {
                        let (got, e) = decode_txns(raw.get());
                        txns = got;
                        err = e.map(|e| e.to_string());
                    }
                    Ok(None) => err = None,
                    Err(e) => err = Some(e.to_string()),
                }
                if let Ok(got) = c.call_timeout::<OverridesState>("overrides.state", (), SYNC_TIMEOUT) {
                    ov = got;
                }
            }
            let mode = fetch_mode(&c);
            let (auto, _, _) = read_default(AUTO_REATTACH_KEY);
            let close = {
                let mut f = lock(&fate);
                f.work_done = true;
                f.dropped
            };
            if close {
                close_remote_on(&c, &id, &topics);
            }
            NetOpenResult { err, created, state: info.state, txns, ov, mode, auto }
        };
        self.p.go(work, move |r: NetOpenResult| {
            guard.armed = false;
            let ran = with_mut(&me, |v| {
                if let Some(err) = &r.err {
                    v.err = err.clone();
                }
                if v.left {
                    v.go_close_remote();
                } else if r.created {
                    // The capture exists even if reading its requests failed: it is this pane's
                    // to close.
                    (v.opened, v.mode, v.state, v.auto_reattach) = (true, r.mode, r.state, r.auto == "1");
                    v.p.set_live("network.close", &v.id);
                    v.set_overrides(r.ov);
                    v.upsert(&r.txns);
                } else {
                    // network.open may have gone through after the client stopped waiting for it.
                    v.go_close_remote();
                }
            });
            if !ran {
                // The viewer is gone: nothing holds the capture any more.
                let (c, id, topics) = (Arc::clone(&guard.c), guard.id.clone(), guard.topics.clone());
                std::thread::spawn(move || close_remote_on(&c, &id, &topics));
            }
        });
    }

    pub fn close_remote(&self) {
        close_remote_on(&self.p.client(), &self.id, &self.topics());
    }

    /// call runs a capture method off the loop and shows why it failed, if it did.
    pub fn call(&self, method: &str, params: serde_json::Value) {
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

    /// resync reads every request again after updates were skipped.
    pub fn resync(&self) {
        let clears = self.clears;
        let c = self.p.client();
        let id = self.id.clone();
        let me = self.me.clone();
        self.p.go(
            move || {
                c.call_timeout::<Vec<NetTransaction>>(
                    "network.transactions",
                    serde_json::json!({ "id": id }),
                    Duration::from_secs(60),
                )
            },
            move |r| {
                if let Ok(txns) = r {
                    with_mut(&me, |v| {
                        if !v.clearing && clears == v.clears {
                            // not a reply from before a clear
                            v.upsert(&txns);
                        }
                    });
                }
            },
        );
    }

    pub fn set_overrides(&mut self, ov: OverridesState) {
        self.overrides = ov;
        // A rule in a group that is off doesn't match, as one that is off itself doesn't.
        self.rules = compile_rules(&self.overrides.active_rules(), self.overrides.master_enabled);
        self.shadowed = self.rules.shadowed_by();
    }

    /// upsert applies request updates: a known id is replaced in place, a new one is appended, so
    /// the list stays in arrival order.
    pub fn upsert(&mut self, batch: &[NetTransaction]) {
        for t in batch {
            if self.removed.get(&t.id).copied().unwrap_or(false) {
                continue;
            }
            if let Some(&i) = self.index.get(&t.id) {
                if let Some(slot) = self.txns.get_mut(i as usize) {
                    *slot = t.clone();
                }
                if t.id == self.selected_id && self.detail {
                    self.fetch_bodies(t, true, None); // it may have finished, with a body to show now
                }
                continue;
            }
            self.index.insert(t.id.clone(), self.txns.len() as i64);
            self.txns.push(t.clone());
        }
        self.refilter();
    }

    /// matches_filter is NetworkSession's filter: a case-insensitive substring of the URL, the
    /// host or the method.
    pub fn matches_filter(&self, t: &NetTransaction, q: &str) -> bool {
        q.is_empty()
            || cw_go_lower(&t.url).contains(q)
            || cw_go_lower(&t.host).contains(q)
            || cw_go_lower(&t.method).contains(q)
    }

    /// in_range is the timeline's filter: the request's time, from its start to its end, overlaps
    /// the selected range.
    pub fn in_range(&self, t: &NetTransaction) -> bool {
        if !self.range_set {
            return true;
        }
        let end = t.finished_at.unwrap_or(t.started_at);
        end >= self.range_from && t.started_at <= self.range_to
    }

    pub fn refilter(&mut self) {
        let q = cw_go_lower(&self.filter.string());
        let mut visible = Vec::new();
        for (i, t) in self.txns.iter().enumerate() {
            if self.matches_filter(t, &q) && self.in_range(t) {
                visible.push(i as i64);
            }
        }
        self.visible = visible;
    }

    /// remove_selected deletes the selected requests from the list and selects the one after
    /// them. jacad has no method to forget a request, so they are dropped here only: they stay out
    /// of this list, and are still in an exported HAR.
    pub fn remove_selected(&mut self) {
        let Some((first, last)) = self.selection() else { return };
        for row in first..=last {
            let Some(id) =
                self.visible.get(row as usize).and_then(|&i| self.txns.get(i as usize)).map(|t| t.id.clone())
            else {
                continue;
            };
            self.bodies.remove(&id);
            self.body_final.remove(&id);
            self.removed.insert(id, true);
        }
        let removed = &self.removed;
        self.txns.retain(|t| !removed.get(&t.id).copied().unwrap_or(false));
        self.index = HashMap::with_capacity(self.txns.len());
        for (n, t) in self.txns.iter().enumerate() {
            self.index.insert(t.id.clone(), n as i64);
        }
        (self.selected_id, self.anchor_id) = (String::new(), String::new());
        self.refilter();
        if self.visible.is_empty() {
            self.detail = false;
            return;
        }
        self.select_row(first.min(self.visible.len() as i64 - 1));
    }

    /// time_span is the capture's time domain: from the first request's start to the last one's
    /// end. None when nothing is captured (Go's zero times and ok false).
    pub fn time_span(&self) -> Option<(GoTime, GoTime)> {
        let (mut from, mut to) = (go_zero_time(), go_zero_time());
        for (i, t) in self.txns.iter().enumerate() {
            let end = t.finished_at.unwrap_or(t.started_at);
            if i == 0 || t.started_at < from {
                from = t.started_at;
            }
            if i == 0 || end > to {
                to = end;
            }
        }
        if self.txns.is_empty() {
            return None;
        }
        Some((from, to))
    }

    /// timeline is the app's timeline strip: every request a bar from its start to its end,
    /// colored by how it went, in lanes by arrival so neighbours don't hide each other. The
    /// selected time range is drawn reversed, with a button at the right that clears it.
    pub fn timeline(&mut self, cols: i64) -> Vec<String> {
        let Some((from, to)) = self.time_span() else { return Vec::new() };
        if cols < 20 {
            return Vec::new();
        }
        let mut span = nanos(sub_time(&to, &from));
        if span <= 0 {
            span = 1_000_000; // a millisecond
        }
        let column = |at: &GoTime| -> i64 {
            let x = (nanos(sub_time(at, &from)) as f64 / span as f64 * (cols - 1) as f64) as i64;
            x.min(cols - 1).max(0)
        };
        let lanes = TIMELINE_LANES as usize;
        let mut styles: Vec<Vec<String>> = vec![vec![String::new(); cols as usize]; lanes];
        for (i, t) in self.txns.iter().enumerate() {
            let end = t.finished_at.unwrap_or(t.started_at);
            let mut style = status_color(t);
            if style == SGR_DIM {
                // no status yet: still visible on the strip
                style = format!("\x1b[{}m", *COLOR_CYAN);
            }
            for x in column(&t.started_at)..=column(&end) {
                if let Some(cell) = styles.get_mut(i % lanes).and_then(|lane| lane.get_mut(x as usize)) {
                    *cell = style.clone();
                }
            }
        }
        // The range being dragged, else the one selected, as columns.
        let (mut sel0, mut sel1) = (-1, -1);
        if self.dragging {
            (sel0, sel1) = (self.drag_from.min(self.drag_to) - 1, self.drag_from.max(self.drag_to) - 1);
        } else if self.range_set {
            (sel0, sel1) = (column(&self.range_from), column(&self.range_to));
        }
        // The app's "Clear time selection" button takes the top right corner while a range is set.
        self.clear_x = 0;
        if self.range_set {
            self.clear_x = cols;
        }
        let mut out = Vec::with_capacity(lanes);
        for (lane, lane_styles) in styles.iter().enumerate() {
            let mut b = String::new();
            let mut width = cols;
            if lane == 0 && self.range_set {
                width = cols - 2;
            }
            for x in 0..width {
                let (mut style, mut glyph) = (lane_styles.get(x as usize).cloned().unwrap_or_default(), "━");
                if style.is_empty() {
                    (style, glyph) = (SGR_DIM.to_string(), "·");
                    if lane as i64 != TIMELINE_LANES / 2 {
                        glyph = " ";
                    }
                }
                if x >= sel0 && x <= sel1 {
                    style += SGR_REV;
                }
                b.push_str(&style);
                b.push_str(glyph);
                b.push_str(SGR_RESET);
            }
            if width < cols {
                b.push_str(&format!(" {SGR_BOLD}×{SGR_RESET}"));
            }
            out.push(b);
        }
        out
    }

    /// time_at is the time a timeline column (1-based) stands for.
    pub fn time_at(&self, x: i64) -> GoTime {
        let (from, to) = self.time_span().unwrap_or((go_zero_time(), go_zero_time()));
        if self.timeline_cols < 2 {
            return from;
        }
        let x = x.min(self.timeline_cols).max(1);
        let offset =
            (nanos(sub_time(&to, &from)) as f64 * (x - 1) as f64 / (self.timeline_cols - 1) as f64) as i64;
        from.checked_add_signed(chrono::TimeDelta::nanoseconds(offset)).unwrap_or(from)
    }

    /// timeline_mouse handles the timeline's drag: dragging across it selects that time range,
    /// which filters the list; a plain click clears the selection.
    pub fn timeline_mouse(&mut self, m: MouseEvent, released: bool) {
        if !self.dragging {
            (self.dragging, self.drag_from, self.drag_to) = (true, m.x, m.x);
        } else if !released {
            self.drag_to = m.x;
        } else {
            self.dragging = false;
            if self.drag_from == self.drag_to {
                self.range_set = false;
            } else {
                // Out to the far edge of the last column dragged over.
                self.range_set = true;
                (self.range_from, self.range_to) = (
                    self.time_at(self.drag_from.min(self.drag_to)),
                    self.time_at(self.drag_from.max(self.drag_to) + 1),
                );
            }
            self.refilter();
        }
    }

    /// selected_row is the cursor's position among the visible requests, -1 when it isn't there.
    pub fn selected_row(&self) -> i64 {
        self.row_of(&self.selected_id)
    }

    pub fn selected(&self) -> Option<NetTransaction> {
        let &i = self.index.get(&self.selected_id)?;
        self.txns.get(i as usize).cloned()
    }

    /// select_row selects one visible request and, with the detail pane open, loads its bodies.
    pub fn select_row(&mut self, row: i64) {
        self.move_to(row);
        self.anchor_id = self.selected_id.clone();
    }

    /// extend_to moves the cursor to a visible request, keeping where the selection started, so
    /// the requests between the two are selected.
    pub fn extend_to(&mut self, row: i64) {
        if self.anchor_id.is_empty() {
            self.anchor_id = self.selected_id.clone();
        }
        self.move_to(row);
        if self.anchor_id.is_empty() {
            self.anchor_id = self.selected_id.clone();
        }
    }

    pub fn move_to(&mut self, row: i64) {
        if self.visible.is_empty() {
            return;
        }
        let at = clamp_index(row, self.visible.len() as i64);
        let Some(t) = self.visible.get(at as usize).and_then(|&i| self.txns.get(i as usize)).cloned() else {
            return;
        };
        if t.id != self.selected_id {
            self.selected_id = t.id.clone();
            self.detail_content.detail_top = 0;
            self.detail_content.dsel = DetailSel::default();
        }
        self.scrolled = false;
        if self.detail {
            self.fetch_bodies(&t, false, None);
        }
    }

    /// row_of is a request's position among the visible ones, -1 when it isn't there.
    pub fn row_of(&self, id: &str) -> i64 {
        let Some(&i) = self.index.get(id) else { return -1 };
        match self.visible.binary_search(&i) {
            Ok(row) => row as i64,
            Err(_) => -1,
        }
    }

    /// selection is the selected rows among the visible requests, first to last; None when
    /// nothing is selected. Without a Shift selection it is the cursor's row alone.
    pub fn selection(&self) -> Option<(i64, i64)> {
        let cursor = self.row_of(&self.selected_id);
        if cursor < 0 {
            return None;
        }
        let mut anchor = self.row_of(&self.anchor_id);
        if anchor < 0 {
            anchor = cursor;
        }
        Some((anchor.min(cursor), anchor.max(cursor)))
    }

    /// open_detail shows the selected request's detail; focus gives the detail the keys.
    pub fn open_detail(&mut self, focus: bool) {
        let Some(t) = self.selected() else { return };
        (self.detail, self.detail_focus) = (true, focus);
        self.fetch_bodies(&t, false, None);
    }

    /// close_detail is Esc on the detail: it closes the detail and gives the keys back to the
    /// list, which keeps the selection.
    pub fn close_detail(&mut self) {
        (self.detail, self.detail_focus) = (false, false);
    }

    /// fetch_bodies loads a request's bodies, which list and update events leave out, and runs
    /// then with them (None when there are none to have). Bodies fetched while the request was
    /// still in flight lack the response, so they are fetched again once it has finished; refresh
    /// fetches again regardless.
    pub fn fetch_bodies(&mut self, t: &NetTransaction, refresh: bool, then: NetBodiesThen) {
        let (held, ok) = self.held_bodies(t);
        if ok && !refresh {
            if let Some(then) = then {
                then(self, held);
            }
            return;
        }
        if self.fetching.get(&t.id).copied().unwrap_or(false) && then.is_none() {
            return;
        }
        self.fetching.insert(t.id.clone(), true);
        let (finished, clears) = (t.finished_at.is_some() || !t.error.is_empty(), self.clears);
        let c = self.p.client();
        let (id, tid) = (self.id.clone(), t.id.clone());
        let me = self.me.clone();
        // With a then (a copy), the reply holds the viewer as Go's goroutine does, so the copy
        // still runs after the viewer has left the screen.
        let held_viewer = then.as_ref().and_then(|_| self.me.upgrade());
        self.p.go(
            move || {
                c.call::<Option<NetBodies>>(
                    "network.body",
                    serde_json::json!({ "id": id, "transaction": tid }),
                )
            },
            {
                let tid = t.id.clone();
                move |r| {
                    let _held_viewer = held_viewer;
                    with_mut(&me, |v| {
                        if clears != v.clears {
                            return; // the list was cleared meanwhile
                        }
                        v.fetching.remove(&tid);
                        if let Ok(Some(got)) = r {
                            v.bodies.insert(tid.clone(), got);
                            v.body_final.insert(tid.clone(), finished);
                        }
                        if let Some(then) = then {
                            let held = v.bodies.get(&tid).cloned();
                            then(v, held);
                        }
                    });
                }
            },
        );
    }

    /// held_bodies is a request's bodies when there is nothing more to fetch for it: it has none,
    /// or they were fetched after it finished. The bool is Go's ok; the bodies are None when
    /// none are held.
    pub fn held_bodies(&self, t: &NetTransaction) -> (Option<NetBodies>, bool) {
        if !t.bodies_evicted {
            return (self.bodies.get(&t.id).cloned(), true);
        }
        let held = self.bodies.get(&t.id).cloned();
        let ok = held.is_some();
        (held, ok && self.body_final.get(&t.id).copied().unwrap_or(false))
    }

    /// arming is the capture's arming state: the override engine's for this app, else the
    /// agent's attach state (NetworkSession.armingState).
    pub fn arming(&self) -> ArmingState {
        let a = self.overrides.arming(&self.device.id, &self.state.target_package);
        if !a.state.is_empty() && a.state != "idle" {
            return a;
        }
        self.state.attach_state.clone()
    }

    /// transport is the interception point of the capture's source: the chosen one, else the
    /// first one offered.
    pub fn transport(&self) -> Transport {
        transport_for(&self.device.platform, &self.source_id())
    }

    /// source_id is the capture's chosen source, else the first one offered, "" when neither is
    /// known.
    ///
    /// A mode switch reopens the chooser but keeps selected_source_id, which the new mode may not
    /// offer, so it counts only while has_selected_mode is set.
    pub fn source_id(&self) -> String {
        if self.state.has_selected_mode && !self.state.selected_source_id.is_empty() {
            return self.state.selected_source_id.clone();
        }
        if let Some(first) = self.state.offered_source_ids.as_ref().and_then(|ids| ids.first()) {
            return first.clone();
        }
        String::new()
    }

    /// chooser_sources are the chooser's rows: the offered sources this client can start, agent
    /// and mitm. A jacad that doesn't send the offered sources only has the agent.
    pub fn chooser_sources(&self) -> Vec<String> {
        let Some(offered) = &self.state.offered_source_ids else {
            return vec![SOURCE_AGENT.to_string()];
        };
        offered.iter().filter(|id| *id == SOURCE_AGENT || *id == SOURCE_MITM).cloned().collect()
    }

    /// offers is whether the chooser has a row for a source.
    pub fn offers(&self, source_id: &str) -> bool {
        self.chooser_sources().iter().any(|id| id == source_id)
    }

    /// choose starts a row of the chooser: the app list for the agent, the device proxy for mitm.
    pub fn choose(&mut self, row: i64) {
        let sources = self.chooser_sources();
        if sources.is_empty() {
            return;
        }
        self.chooser_row = clamp_index(row, sources.len() as i64);
        match sources.get(self.chooser_row as usize).map(String::as_str) {
            Some(SOURCE_MITM) => self.select_mitm(),
            _ => self.open_apps(),
        }
    }

    /// select_mitm captures the whole device through the device proxy. There is no app to choose.
    pub fn select_mitm(&mut self) {
        self.err.clear();
        self.call("network.select", serde_json::json!({ "id": self.id, "sourceID": SOURCE_MITM }));
    }

    /// shows_banner is the app's attach banner: a running capture whose app is closed or came
    /// back without the agent.
    pub fn shows_banner(&self) -> bool {
        let state = self.arming().state;
        self.state.is_running && (state == "detached" || state == "waitingForApp")
    }

    /// shows_chooser is the app's capture chooser: nothing chosen yet and nothing captured.
    pub fn shows_chooser(&self) -> bool {
        self.opened && !self.state.has_selected_mode && !self.state.is_running && self.txns.is_empty()
    }

    /// set_target captures an app with the in-process agent (a running capture restarts on it).
    pub fn set_target(&mut self, pkg: &str) {
        self.err.clear();
        self.call(
            "network.select",
            serde_json::json!({ "id": self.id, "sourceID": "agent", "package": pkg }),
        );
    }

    /// toggle is the app's transport button. There is no resume method: starting again selects
    /// the same source and app.
    pub fn toggle(&mut self) {
        if self.state.is_running {
            self.call("network.stop", serde_json::json!({ "id": self.id }));
        } else if self.device.is_mac() {
            self.err.clear();
            self.call("network.select", serde_json::json!({ "id": self.id, "sourceID": SOURCE_BROWSER }));
        } else if self.state.selected_source_id == SOURCE_MITM && self.offers(SOURCE_MITM) {
            self.select_mitm();
        } else if !self.state.target_package.is_empty() && self.offers(SOURCE_AGENT) {
            let pkg = self.state.target_package.clone();
            self.set_target(&pkg);
        } else if self.offers(SOURCE_AGENT) {
            self.open_apps();
        } else if self.offers(SOURCE_MITM) {
            self.select_mitm();
        }
    }

    /// clear forgets the captured requests here and in jacad. Updates published before the clear
    /// lands would bring rows back, so they are dropped until the list has been read again after
    /// it.
    pub fn clear(&mut self) {
        self.reset();
        self.clearing = true;
        let clears = self.clears;
        let c = self.p.client();
        let id = self.id.clone();
        let me = self.me.clone();
        self.p.go(
            move || -> Res<Vec<NetTransaction>> {
                c.call::<Ignore>("network.clear", serde_json::json!({ "id": id }))?;
                c.call_timeout::<Vec<NetTransaction>>(
                    "network.transactions",
                    serde_json::json!({ "id": id }),
                    Duration::from_secs(60),
                )
            },
            move |r| {
                with_mut(&me, |v| {
                    if clears != v.clears {
                        return; // cleared again meanwhile; that clear finishes the job
                    }
                    v.clearing = false;
                    let txns = match r {
                        Ok(txns) => txns,
                        Err(err) => {
                            v.err = err.to_string();
                            return;
                        }
                    };
                    v.reset();
                    v.clears = clears; // reset counts a clear; this one is the same
                    v.upsert(&txns);
                });
            },
        );
    }

    /// reset empties the list and everything held about its requests.
    pub fn reset(&mut self) {
        (self.txns, self.visible, self.index) = (Vec::new(), Vec::new(), HashMap::new());
        (self.bodies, self.body_final, self.fetching) = (HashMap::new(), HashMap::new(), HashMap::new());
        (self.selected_id, self.anchor_id, self.detail, self.top, self.scrolled) =
            (String::new(), String::new(), false, 0, false);
        (self.removed, self.range_set, self.dragging) = (HashMap::new(), false, false);
        self.clears += 1;
    }

    /// export_har is the app's Export HAR: every captured request, saved where the macOS save
    /// dialog says, under the app's default name for a network tab.
    pub fn export_har(&mut self) {
        let name = format!("Network · {}", self.device.display_model()).replace(['/', ':'], "-") + ".har";
        (self.err, self.saved) = (String::new(), String::new());
        let c = self.p.client();
        let id = self.id.clone();
        let me = self.me.clone();
        self.p.go(
            move || -> Res<String> {
                let encoded = c.call_timeout::<Option<String>>(
                    "network.exportHAR",
                    serde_json::json!({ "id": id }),
                    Duration::from_secs(120),
                )?;
                let mut path = String::new();
                if let Some(encoded) = encoded {
                    let data = go_std_decode(&encoded)?;
                    path = choose_save_path(&name)?;
                    if !path.is_empty() {
                        net_write_file(&path, &data)?;
                    }
                }
                Ok(path)
            },
            move |r| {
                with_mut(&me, |v| match r {
                    Err(err) => v.err = err.to_string(),
                    Ok(path) => v.saved = path,
                });
            },
        );
    }

    pub fn copy(&self, text: &str) {
        let write = COPY_TO_CLIPBOARD.get();
        let text = text.to_string();
        self.copy_with(move || write(&text).err().map(|e| e.to_string()));
    }

    /// copy_bytes is copy for bytes that may not be UTF-8: they reach the clipboard unchanged.
    pub fn copy_bytes(&self, b: &[u8]) {
        let write = COPY_BYTES_TO_CLIPBOARD.get();
        let b = b.to_vec();
        self.copy_with(move || write(&b).err().map(|e| e.to_string()));
    }

    fn copy_with(&self, work: impl FnOnce() -> Option<String> + Send + 'static) {
        let me = self.me.clone();
        self.p.go(work, move |err| {
            with_mut(&me, |v| match err {
                Some(err) => v.err = err,
                None => {
                    let p = v.p.clone();
                    v.snack.show(&p, COPIED_NOTICE);
                }
            });
        });
    }

    pub fn badge(&self, t: &NetTransaction) -> OverrideBadge {
        if !t.overridden_by_rule_id.is_empty() {
            for r in &self.overrides.rules {
                if equal_fold(&r.id, &t.overridden_by_rule_id) {
                    return OverrideBadge { kind: "applied".into(), text: r.display_name() };
                }
            }
        }
        if !self.overrides.master_enabled {
            return OverrideBadge::default();
        }
        let Some(rule) = self.matching_rule(t) else { return OverrideBadge::default() };
        let msg = self.arming().blocked_message();
        if !msg.is_empty() {
            return OverrideBadge { kind: "blocked".into(), text: msg };
        }
        if self.state.has_running_source {
            let msg = skip_reason(
                &rule,
                self.transport(),
                self.state.intercept_capabilities,
                self.overrides.master_enabled,
            );
            if !msg.is_empty() {
                return OverrideBadge { kind: "blocked".into(), text: msg };
            }
        }
        OverrideBadge { kind: "willApply".into(), text: rule.display_name() }
    }

    /// matching_rule is the rule that would answer t on this capture's transport.
    pub fn matching_rule(&self, t: &NetTransaction) -> Option<OverrideRule> {
        self.rules.matching_rule_on(&t.url, &t.method, self.transport(), &self.device.id)
    }

    /// gate_reason is why this request can't be overridden, "" when it can.
    pub fn gate_reason(&self, t: &NetTransaction) -> String {
        row_gate_reason(self.transport(), t, self.state.has_running_source, &self.arming())
    }

    /// override_request opens the editor for a request: on the rule that already answers it,
    /// unless another is asked for, else on a new rule seeded with the response it got.
    pub fn override_request(&mut self, t: &NetTransaction, another: bool) {
        let reason = self.gate_reason(t);
        if !reason.is_empty() {
            self.err = reason;
            return;
        }
        if let Some(existing) = self.matching_rule(t)
            && !another
        {
            self.open_editor(existing, false, "");
            return;
        }
        let t2 = t.clone();
        self.fetch_bodies(
            t,
            false,
            Some(Box::new(move |v: &mut NetViewer, b: Option<NetBodies>| {
                let body = b.map(|b| b.response).unwrap_or_default();
                let (rule, err) = seed_rule(&t2, &body);
                if let Some(err) = err {
                    v.err = err.to_string();
                    return;
                }
                v.open_editor(rule, true, &seed_warning(&t2, &body));
            })),
        );
    }

    /// open_row_menu shows the app's request menu (NetworkSessionView.rowMenu) at a cell.
    pub fn open_row_menu(&mut self, t: &NetTransaction, x: i64, y: i64) {
        let mut first = "Override response…".to_string();
        let existing = self.matching_rule(t);
        let matched = existing.is_some();
        if let Some(existing) = &existing {
            first = format!("Edit override “{}”", existing.display_name());
        }
        let item = |label: &str, act: NetAct| MenuItem { label: label.to_string(), act: Some(act) };
        let tt = t.clone();
        let mut items = vec![item(&first, Rc::new(move |v: &mut NetViewer| v.override_request(&tt, false)))];
        if matched {
            let tt = t.clone();
            items.push(item(
                "Add another override…",
                Rc::new(move |v: &mut NetViewer| v.override_request(&tt, true)),
            ));
        }
        let (t1, t2, t3, t4) = (t.clone(), t.clone(), t.clone(), t.clone());
        items.extend([
            MenuItem::default(),
            item("Copy as cURL", Rc::new(move |v: &mut NetViewer| v.copy_curl(&t1))),
            item("Copy URL", Rc::new(move |v: &mut NetViewer| v.copy(&t2.url))),
            item(
                "Copy response body",
                Rc::new(move |v: &mut NetViewer| {
                    v.fetch_bodies(
                        &t3,
                        false,
                        Some(Box::new(|v: &mut NetViewer, b: Option<NetBodies>| {
                            if let Some(b) = b {
                                v.copy_bytes(&b.response);
                            }
                        })),
                    )
                }),
            ),
            MenuItem::default(),
            item(
                "Filter by this host",
                Rc::new(move |v: &mut NetViewer| {
                    v.filter.set(&t4.host);
                    v.refilter();
                }),
            ),
        ]);
        (self.menu, self.focus) = (Some(PopupMenu { x, y, items, ..Default::default() }), NetFocus::NetMenu);
    }

    /// open_browser opens This Mac's Chrome window again after it was closed.
    pub fn open_browser(&mut self) {
        if self.device.is_mac() && self.state.is_running {
            self.call("network.openBrowser", serde_json::json!({ "id": self.id }));
        }
    }

    pub fn open_apps(&mut self) {
        if self.device.is_mac() || !self.offers(SOURCE_AGENT) {
            return; // no apps: the capture is the Chrome window, or the whole device
        }
        self.focus = NetFocus::NetApps;
        let (p, device_id, me) = (self.p.clone(), self.device.id.clone(), self.me.clone());
        self.apps.open(&p, &device_id, me, |v: &mut NetViewer| &mut v.apps);
    }

    /// page scrolls the detail pane when it is open, else moves the selection a page.
    /// page moves the selection a page.
    pub fn page(&mut self, dir: i64) {
        self.select_row(0.max(self.selected_row() + dir * self.list_rows.max(1)));
    }

    /// detail_key handles a key while the detail has the keys: the arrows and j, k scroll it, Page
    /// Up and Down page it, and Left and Right switch its tabs. It reports whether the key was one
    /// of those; the others act as they do on the list.
    pub fn detail_key(&mut self, k: &[u8]) -> bool {
        let d = &mut self.detail_content;
        if is_page_up(k) {
            d.detail_top = 0.max(d.detail_top - 1.max(self.list_rows - 4));
        } else if is_page_down(k) {
            d.detail_top += 1.max(self.list_rows - 4);
        } else if is_up(k) {
            d.detail_top = 0.max(d.detail_top - 1);
        } else if is_down(k) {
            d.detail_top += 1;
        } else if is_arrow_left(k) {
            self.set_tab(self.tab - 1);
        } else if is_arrow_right(k) {
            self.set_tab(self.tab + 1);
        } else if is_enter(k) {
        } else {
            return false;
        }
        true
    }

    pub fn set_tab(&mut self, tab: i64) {
        if self.detail {
            let n = NET_TABS.len() as i64;
            (self.tab, self.detail_content.detail_top, self.detail_content.dsel) =
                ((tab + n) % n, 0, DetailSel::default());
        }
    }

    /// copy_body copies the selected request's response body, fetching it if need be, as the
    /// menu's "Copy response body" does. With the Request tab open it copies the request body
    /// shown there, as that tab's Copy button does.
    pub fn copy_body(&mut self) {
        let Some(t) = self.selected() else { return };
        let request = self.detail && self.tab == TAB_REQUEST;
        let t2 = t.clone();
        self.fetch_bodies(
            &t,
            false,
            Some(Box::new(move |v: &mut NetViewer, _: Option<NetBodies>| {
                let text = v.body_text(&t2, request);
                v.copy(&text);
            })),
        );
    }

    /// copy_curl copies the request as a curl command, with its body fetched first when it isn't
    /// held.
    pub fn copy_curl(&mut self, t: &NetTransaction) {
        let t2 = t.clone();
        self.fetch_bodies(
            t,
            false,
            Some(Box::new(move |v: &mut NetViewer, b: Option<NetBodies>| {
                let body = b.map(|b| b.request).unwrap_or_default();
                v.copy(&curl_command(&t2, &body));
            })),
        );
    }

    pub fn menu_key(&mut self, k: &[u8]) {
        if is_esc(k) || k == b"q" {
            (self.menu, self.focus) = (None, NetFocus::NetList);
        } else if is_up(k) {
            if let Some(menu) = &mut self.menu {
                menu.move_(-1);
            }
        } else if is_down(k) {
            if let Some(menu) = &mut self.menu {
                menu.move_(1);
            }
        } else if is_enter(k) {
            let menu = self.menu.take();
            self.focus = NetFocus::NetList;
            let act =
                menu.as_ref().and_then(|m| m.items.get(m.selected as usize)).and_then(|it| it.act.clone());
            if let Some(act) = act {
                act(self);
            }
        }
    }

    pub fn mouse(&mut self, m: MouseEvent) {
        const WHEEL_UP: i64 = 64;
        const WHEEL_DOWN: i64 = 65;
        const WHEEL_LINES: i64 = 3;
        // A drag on the timeline runs until the button is released (the report's final byte in SGR
        // mode; some terminals send button 3 instead).
        let released = !m.press || (m.button & MOUSE_DRAG == 0 && m.button & 3 == 3);
        if self.dragging && (m.button & MOUSE_DRAG != 0 || released) {
            self.timeline_mouse(m, released);
            return;
        }
        if self.detail_content.dsel.dragging && (m.button & MOUSE_DRAG != 0 || released) {
            let mut copied = Vec::new();
            self.detail_content.detail_drag(m, released, |text| copied.push(text.to_string()));
            for text in copied {
                self.copy(&text);
            }
            return;
        }
        if !m.press {
            return;
        }
        match self.focus {
            NetFocus::NetOverrides | NetFocus::NetEditor => {
                self.overrides_mouse(m);
                return;
            }
            NetFocus::NetHelp => {
                if m.button == 0 {
                    self.focus = NetFocus::NetList;
                }
                return;
            }
            NetFocus::NetMenu => {
                let menu = self.menu.take();
                self.focus = NetFocus::NetList;
                if let Some(menu) = menu {
                    let i = menu.item_at(m.x, m.y);
                    if m.button == 0
                        && i >= 0
                        && let Some(act) = menu.items.get(i as usize).and_then(|it| it.act.clone())
                    {
                        act(self);
                    }
                }
                return;
            }
            NetFocus::NetApps => {
                let (pkg, done) = self.apps.mouse(m);
                if !pkg.is_empty() {
                    self.focus = NetFocus::NetList;
                    self.set_target(&pkg);
                } else if done {
                    self.focus = NetFocus::NetList;
                }
                return;
            }
            _ => {}
        }
        let (rows, _) = term_size();
        let in_detail = self.detail && m.x > self.list_w;
        let row = m.y - self.list_top + self.top;
        if m.button == WHEEL_UP || m.button == WHEEL_DOWN {
            let mut by = WHEEL_LINES;
            if m.button == WHEEL_UP {
                by = -WHEEL_LINES;
            }
            if in_detail {
                self.detail_content.detail_top = 0.max(self.detail_content.detail_top + by);
            } else {
                (self.top, self.scrolled) = (0.max(self.top + by), true);
            }
        } else if m.button != 0 && m.button != 2 {
        } else if m.y <= toolbar_rows(rows) {
            self.focus = NetFocus::NetList;
            if m.button == 0 {
                let hit = self.hits.iter().rev().find(|h| m.x >= h.x0 && m.x <= h.x1).map(|h| h.act.clone());
                if let Some(act) = hit {
                    act(self);
                }
            }
        } else if m.button == 0
            && self.timeline_top > 0
            && m.y >= self.timeline_top
            && m.y < self.timeline_top + TIMELINE_LANES
        {
            self.focus = NetFocus::NetList;
            if self.clear_x > 0 && m.y == self.timeline_top && m.x >= self.clear_x - 1 {
                self.range_set = false;
                self.refilter();
                return;
            }
            self.timeline_mouse(m, false);
        } else if m.button == 0 && self.banner_hit(m) {
        } else if m.button == 0
            && m.y == rows
            && self.help_x0 > 0
            && m.x >= self.help_x0
            && m.x <= self.help_x1
        {
            self.focus = NetFocus::NetHelp;
        } else if in_detail && m.button == 0 {
            self.focus = NetFocus::NetList;
            if m.y == self.list_top - 1 && m.x >= self.close_x0 && m.x <= self.close_x1 {
                self.close_detail();
                return;
            }
            self.detail_focus = true;
            if m.y == self.list_top {
                let acts: Vec<NetAct> = self
                    .tab_hits
                    .iter()
                    .filter(|h| m.x >= h.x0 && m.x <= h.x1)
                    .map(|h| h.act.clone())
                    .collect();
                for act in acts {
                    act(self);
                }
            } else {
                let mut copied = Vec::new();
                let act = self.detail_content.detail_press(m, |text| copied.push(text.to_string()));
                if let Some(act) = act {
                    act(self);
                }
                for text in copied {
                    self.copy(&text);
                }
            }
        } else if in_detail && m.button == 2 {
            let menu = self
                .detail_content
                .detail_menu(m, |text| Rc::new(move |v: &mut NetViewer| v.copy(&text)) as NetAct);
            if let Some(menu) = menu {
                (self.menu, self.focus) = (Some(menu), NetFocus::NetMenu);
            }
        } else if in_detail {
        } else if self.shows_chooser() && m.button == 0 && m.y >= self.list_top {
            self.focus = NetFocus::NetList;
            let rows: Vec<i64> = self
                .chooser_hits
                .iter()
                .enumerate()
                .filter(|(_, h)| m.y >= h.x0 && m.y <= h.x1)
                .map(|(i, _)| i as i64)
                .collect();
            for i in rows {
                self.choose(i);
            }
        } else if m.y >= self.list_top
            && row >= 0
            && row < self.visible.len() as i64
            && m.y < self.list_top + self.list_rows
        {
            self.focus = NetFocus::NetList;
            self.select_row(row);
            if m.button == 2 {
                if let Some(t) = self.selected() {
                    self.open_row_menu(&t, m.x, m.y);
                }
                return;
            }
            self.open_detail(false);
        }
    }

    pub fn help_keys(&self) -> Vec<[String; 2]> {
        let mut keys = key_pairs(&[
            ["p  space", "Start capture"],
            ["c", "Clear"],
            ["a", "Inspect app"],
            ["/", "Filter by URL, host, method…"],
            ["o", "Overrides"],
            ["O", "Override response…"],
            ["P", "Pause all overrides"],
            ["S", "Export HAR"],
            ["j  k", "Select request"],
            ["Enter  →", "Inspect request"],
            ["Esc", "Back"],
            ["Tab  ←  →  1-5", "Switch tab"],
            ["PgUp  PgDn", "Scroll"],
            ["C", "Copy response body"],
            ["u", "Copy as cURL"],
            ["Shift+↑ ↓ PgUp PgDn", "Select requests"],
            ["Backspace", "Delete request"],
            ["m", "Request menu"],
            ["G", "Follow new requests"],
            ["M", "inspection mode"],
        ]);
        if self.state.is_running {
            keys[0][1] = "Stop capture".to_string();
        }
        if self.device.is_mac() {
            keys[2] = ["b".to_string(), "Open Chrome".to_string()];
        } else if !self.offers(SOURCE_AGENT) {
            keys.remove(2); // the device proxy has no app to choose
        }
        // R acts only on a detached agent; a simulator on the MITM proxy never detaches.
        if self.device.platform == "iosSimulator" && self.offers(SOURCE_AGENT) {
            keys.push(["R".to_string(), "Relaunch & re-attach".to_string()]);
        }
        keys.extend(key_pairs(&[["?", "Help"], ["q", "Quit"]]));
        keys
    }

    /// overrides_badge is the count on the Overrides button and its tint, by how the rules stand
    /// on this capture (OverridesToolbarButton.phase): (text, style).
    pub fn overrides_badge(&self) -> (String, String) {
        let enabled = self.overrides.rules.iter().filter(|r| self.overrides.rule_on(r)).count();
        let arming = self.arming();
        if enabled == 0 {
            return (String::new(), String::new());
        } else if !self.overrides.master_enabled || !self.state.has_running_source {
            return (enabled.to_string(), SGR_DIM.to_string());
        } else if !self.state.intercept_wired {
            return (enabled.to_string(), SGR_YELLOW.to_string());
        } else if arming.state == "failed" || arming.state == "agentTooOld" {
            return ("!".to_string(), SGR_RED.to_string());
        } else if !arming.blocked_message().is_empty() {
            return (format!("0 of {enabled}"), SGR_YELLOW.to_string());
        }
        let mut ok = 0;
        for r in &self.overrides.rules {
            if self.overrides.rule_on(r)
                && skip_reason(r, self.transport(), self.state.intercept_capabilities, true).is_empty()
            {
                ok += 1;
            }
        }
        if ok < enabled {
            return (format!("{ok} of {enabled}"), SGR_YELLOW.to_string());
        }
        (enabled.to_string(), BORDER_STYLE.to_string())
    }

    /// toolbar is the app's: start/stop, Clear, the app being inspected, the filter, Overrides and
    /// Export HAR, with the capture mode at the right where there is room. Where the filter
    /// doesn't fit, the chips lose their padding first, then Export HAR goes (it stays on S); the
    /// filter is left out only after that.
    pub fn toolbar(&mut self, cols: i64, height: i64) -> Vec<String> {
        let (mut b, mut complete) = self.toolbar_at(cols, height, 0);
        if !complete {
            (b, complete) = self.toolbar_at(cols, height, 1);
        }
        if !complete {
            let (compact, ok) = self.toolbar_at(cols, height, 2);
            if ok {
                b = compact;
            }
        }
        let rows = b.rows();
        self.hits = b.hits;
        rows
    }

    /// toolbar_at builds the toolbar at a level of compaction: 0 as roomy as the height allows, 1
    /// with one cell of padding each side of a chip's label, 2 also without Export HAR. It reports
    /// whether the filter field is drawn.
    pub fn toolbar_at(&self, cols: i64, height: i64, level: i64) -> (BarBuilder<NetAct>, bool) {
        let mut b = BarBuilder::<NetAct> { cols, tall: height >= 3, ..Default::default() };
        let mut complete = false;
        if level >= 1 {
            b.chip_padding = 1;
        }
        let toggle: NetAct = Rc::new(|v: &mut NetViewer| v.toggle());
        if self.state.is_running {
            b.chip("■", &badge_style(&COLOR_RED), toggle);
        } else {
            b.chip("▶", &badge_style(&COLOR_GREEN), toggle);
        }
        b.chip("Clear", "", Rc::new(|v: &mut NetViewer| v.clear()));
        let mut mode = "in-process";
        if self.device.is_mac() {
            mode = "browser";
            if self.state.is_running {
                b.chip("Open Chrome", SGR_BOLD, Rc::new(|v: &mut NetViewer| v.open_browser()));
            }
        } else if self.source_id() == SOURCE_MITM {
            mode = "proxy"; // the whole device: there is no app to choose
        } else {
            let mut app = "Inspect app";
            let pkg = self.state.target_package.as_str();
            if !pkg.is_empty() {
                app = match pkg.rfind('.') {
                    Some(i) => pkg.get(i + 1..).unwrap_or(""),
                    None => pkg,
                };
            }
            b.chip(&(clip(&sanitize(app), 28) + " ▼"), SGR_BOLD, Rc::new(|v: &mut NetViewer| v.open_apps()));
        }

        let mut overrides = "Overrides".to_string();
        let (badge, tint) = self.overrides_badge();
        if !badge.is_empty() {
            overrides += &format!(" {badge}");
        }
        const EXPORT: &str = "Export HAR";
        let with_export = level < 2;
        let mut trailing = b.chip_width(&overrides) + 1;
        if with_export {
            trailing += b.chip_width(EXPORT) + 1;
        }
        let w = 64.min(cols - b.used - 1 - trailing);
        if w >= 16 {
            b.field(
                &self.filter,
                "Filter by URL, host, method…",
                self.focus == NetFocus::NetSearch,
                w,
                Rc::new(|v: &mut NetViewer| v.focus = NetFocus::NetSearch),
            );
            complete = true;
        }
        b.chip(&overrides, &tint, Rc::new(|v: &mut NetViewer| v.open_overrides_list()));
        if with_export {
            b.chip(EXPORT, "", Rc::new(|v: &mut NetViewer| v.export_har()));
        }
        let room = cols - b.used - 2 - mode.len() as i64;
        if room >= 0 {
            // the mode, flush right
            let lead = " ".repeat((room + 1) as usize);
            let mid = format!("{lead}{SGR_DIM}{mode}{SGR_RESET}");
            b.add(room + 1 + mode.len() as i64, &lead, &mid, &lead, None);
        }
        (b, complete)
    }

    /// relaunch is the banner's action: relaunch the app with the agent injected.
    pub fn relaunch(&mut self) {
        if self.arming().state == "detached" {
            self.call("network.relaunchToAttach", serde_json::json!({ "id": self.id }));
        }
    }

    /// offers_auto_reattach is whether the banner shows the app's setting for relaunching without
    /// asking: it exists for the iOS Simulator, and only in Agent HTTPS debugging.
    pub fn offers_auto_reattach(&self) -> bool {
        self.device.platform == "iosSimulator" && self.mode == MODE_AGENT && self.arming().state == "detached"
    }

    /// toggle_auto_reattach flips the app's setting. It shows the new value at once and goes back
    /// if the write fails.
    pub fn toggle_auto_reattach(&mut self) {
        let on = !self.auto_reattach;
        (self.auto_reattach, self.err) = (on, String::new());
        let me = self.me.clone();
        self.p.go(
            move || write_bool_default(AUTO_REATTACH_KEY, on).err().map(|e| e.to_string()),
            move |err| {
                if let Some(err) = err {
                    with_mut(&me, |v| (v.auto_reattach, v.err) = (!on, err));
                }
            },
        );
    }

    /// banner_hit runs the banner button under a click, if there is one.
    pub fn banner_hit(&mut self, m: MouseEvent) -> bool {
        let hit = self
            .banner_hits
            .iter()
            .find(|h| m.y == h.row && m.x >= h.x0 && m.x <= h.x1)
            .map(|h| h.act.clone());
        match hit {
            Some(act) => {
                act(self, 0);
                true
            }
            None => false,
        }
    }

    /// banner is the app's attach banner (a warning notice): why capture paused, and for an app
    /// that came back without the agent, the button that brings it back. Tall, it takes two rows,
    /// the second holding the button and, on the iOS Simulator, the app's setting to do it without
    /// asking. top is the screen row it starts on.
    pub fn banner(&mut self, cols: i64, tall: bool, top: i64) -> Vec<String> {
        const ACTION: &str = " R  Relaunch & re-attach ";
        const AUTO: &str = "Re-attach to iOS Simulator apps automatically";
        let action_len = ACTION.len() as i64;
        let arming = self.arming();
        let mut title = "Capture detached";
        if arming.state == "waitingForApp" {
            title = "Capture paused";
        }
        let message = sanitize(&arming.blocked_message());
        let button = format!("{}{ACTION}{SGR_RESET}", badge_style(&COLOR_YELLOW));
        if arming.state != "detached" || cols < action_len + 12 {
            return vec![banner_notice(title, &message, cols)];
        }
        let relaunch: NetColAct = Rc::new(|v: &mut NetViewer, _: i64| v.relaunch());
        if !tall {
            // One row: the notice, and the button at the right.
            let w = cols - action_len - 1;
            self.banner_hits.push(BoxHit {
                row: top,
                x0: w + 2,
                x1: w + 1 + action_len,
                act: relaunch,
                drag: None,
            });
            return vec![format!("{} {button}", banner_notice(title, &message, w))];
        }
        self.banner_hits.push(BoxHit { row: top + 1, x0: 3, x1: 2 + action_len, act: relaunch, drag: None });
        let mut second = format!("{}▌{SGR_RESET} {button}", *SGR_YELLOW);
        if self.offers_auto_reattach() {
            let x = 2 + action_len + 4;
            if x + TOGGLE_CELLS + AUTO.len() as i64 <= cols {
                second += &format!("   {} {AUTO}", toggle_switch(self.auto_reattach, false));
                self.banner_hits.push(BoxHit {
                    row: top + 1,
                    x0: x,
                    x1: x + TOGGLE_CELLS + AUTO.len() as i64,
                    act: Rc::new(|v: &mut NetViewer, _: i64| v.toggle_auto_reattach()),
                    drag: None,
                });
            }
        }
        vec![banner_notice(title, &message, cols), pad_styled(&second, cols)]
    }

    /// list_column draws the request list w cells wide and n rows tall: the column headers, then
    /// the requests (or the chooser or an empty state).
    pub fn list_column(&mut self, w: i64, n: i64) -> Vec<String> {
        let mut out: Vec<String> = Vec::with_capacity(n.max(0) as usize);
        if w <= 0 {
            while (out.len() as i64) < n {
                out.push(String::new());
            }
            return out;
        }
        // Columns: the override mark, Status, Method, Host, Path (what is left), Size and Time.
        // Path is what tells requests apart, so the narrower the list, the more of the others it
        // leaves out to keep it readable: Size first, then Host, then Time.
        const MARK_W: i64 = 2;
        const STATUS_W: i64 = 7;
        const METHOD_W: i64 = 8;
        const SIZE_W: i64 = 10;
        const TIME_W: i64 = 9;
        const PATH_MIN: i64 = 28;
        let mut path_w = w - MARK_W - STATUS_W - METHOD_W;
        let (mut host_w, mut show_time, mut show_size) = (0, false, false);
        if path_w - TIME_W >= PATH_MIN {
            (show_time, path_w) = (true, path_w - TIME_W);
        }
        let h = 30.min(20.max(w / 5));
        if path_w - h > PATH_MIN + 8 {
            (host_w, path_w) = (h, path_w - h - 1);
        }
        if path_w - SIZE_W >= PATH_MIN + 16 {
            (show_size, path_w) = (true, path_w - SIZE_W);
        }
        let path_w = path_w.max(0);
        // cells lays a row out; style colors each cell (it gets the column's index).
        let cells = |style: &dyn Fn(i64) -> String, values: [&str; 7]| -> String {
            if path_w < 4 {
                // too narrow for columns: the status, method and path in a row
                return style(1) + &fit(&format!("{} {} {}", values[1], values[2], values[4]), w) + SGR_RESET;
            }
            let widths = [MARK_W, STATUS_W, METHOD_W, host_w, path_w, SIZE_W, TIME_W];
            let shown = [true, true, true, host_w > 0, true, show_size, show_time];
            let mut s = String::new();
            for (i, value) in values.iter().enumerate() {
                if !shown[i] {
                    continue;
                }
                let mut text = fit(value, widths[i]);
                match i {
                    3 => text = fit(value, widths[i]) + " ",
                    4 => text = fit(&clip_middle(value, widths[i]), widths[i]),
                    _ => {}
                }
                let st = style(i as i64);
                if !st.is_empty() {
                    text = st + &text + SGR_RESET;
                }
                s.push_str(&text);
            }
            pad_styled(&s, w)
        };
        // The headers are quiet, and in the accent while the list has the keys beside an open
        // detail.
        let mut header_style = format!("{SGR_BOLD}{}", *TERTIARY_STYLE);
        if self.detail && self.detail_focus {
            header_style = TERTIARY_STYLE.to_string();
        } else if self.detail {
            header_style = SECTION_STYLE.to_string();
        }
        out.push(cells(
            &|_| header_style.clone(),
            ["", "STATUS", "METHOD", "HOST", "PATH", " SIZE", " TIME"],
        ));

        let room = n - 1;
        self.chooser_hits.clear();
        if self.shows_chooser() {
            out = self.chooser_rows(out, w, n);
        } else if self.visible.is_empty() {
            let mut text = "Capture stopped";
            if (!self.opened && self.err.is_empty()) || self.state.is_connecting {
                text = "Connecting…";
            } else if self.state.is_running {
                text = "Waiting for traffic…";
            }
            out.push(" ".repeat(w as usize));
            if (out.len() as i64) < n {
                out.push(format!("{SGR_DIM}{}{SGR_RESET}", fit(&format!("  {text}"), w)));
            }
        } else {
            // Follows new requests until one is selected or the list is scrolled by hand.
            let limit = 0.max(self.visible.len() as i64 - room);
            let row = self.selected_row();
            if self.scrolled {
            } else if row < 0 {
                self.top = limit;
            } else if row < self.top {
                self.top = row;
            } else if row >= self.top + room {
                self.top = row - room + 1;
            }
            self.top = 0.max(self.top.min(limit));
            let selection = self.selection();
            let mut i = self.top;
            while i < self.visible.len() as i64 && i < self.top + room {
                let Some(t) = self.visible.get(i as usize).and_then(|&at| self.txns.get(at as usize)) else {
                    i += 1;
                    continue;
                };
                let (size, elapsed) = (format_net_size(t.response_bytes), format_net_duration(t.duration()));
                let badge = self.badge(t);
                let (mut mark, mut mark_style) = ("", String::new());
                match badge.kind.as_str() {
                    "applied" => (mark, mark_style) = ("↯", SGR_YELLOW.to_string()),
                    "willApply" => (mark, mark_style) = ("↯", SGR_DIM.to_string()),
                    "blocked" => (mark, mark_style) = ("!", SGR_YELLOW.to_string()),
                    _ => {}
                }
                let mut status = status_color(t);
                if badge.kind == "applied" {
                    status = SGR_YELLOW.to_string();
                }
                let (host, path) = (sanitize(&t.host), sanitize(&t.path()));
                let (size, elapsed) = (format!(" {size}"), format!(" {elapsed}"));
                let status_text = t.status_text();
                let mut row = cells(
                    &|col| match col {
                        0 => mark_style.clone(),
                        1 => status.clone() + SGR_BOLD,
                        2 | 3 => SECONDARY_STYLE.to_string(),
                        5 | 6 => TERTIARY_STYLE.to_string(),
                        _ => String::new(),
                    },
                    [mark, &status_text, &t.method, &host, &path, &size, &elapsed],
                );
                if let Some((first, last)) = selection
                    && i >= first
                    && i <= last
                {
                    // Every selected request is on the selection color, the cursor's in bold; the
                    // colors of its cells stay, so its status still reads. Quieter while the
                    // detail has the keys.
                    let mut style = SELECTED_ROW_STYLE.to_string();
                    if self.detail && self.detail_focus {
                        style = INACTIVE_ROW_STYLE.to_string();
                    }
                    if t.id == self.selected_id {
                        style += SGR_BOLD;
                    }
                    row = on_row(&row, &style, w);
                }
                out.push(row);
                i += 1;
            }
        }
        while (out.len() as i64) < n {
            out.push(" ".repeat(w as usize));
        }
        out
    }

    /// body_text is the body the Request or Response tab shows (NetworkFormatting.bodyText).
    pub fn body_text(&self, t: &NetTransaction, request: bool) -> String {
        let Some(b) = self.bodies.get(&t.id) else { return String::new() };
        if request {
            return net_body_text(&b.request, &t.request_content_type());
        }
        net_body_text(&b.response, &t.response_content_type)
    }

    /// detail_lines is the selected request's detail for the open tab, w cells wide, with what a
    /// click does on the lines that are buttons: (lines, meta).
    pub fn detail_lines(&self, t: &NetTransaction, w: i64) -> (Vec<String>, Vec<DetailLine<NetAct>>) {
        let mut d = DetailSink { lines: Vec::new(), meta: Vec::new(), w, label_w: 20.min(1.max(w / 2)) };
        let body = |d: &mut DetailSink, request: bool| {
            let text = self.body_text(t, request);
            if text.is_empty() {
                d.plain(format!("{SGR_DIM}No body.{SGR_RESET}"));
                return;
            }
            let copied = text.clone();
            d.button("", "Copy", Rc::new(move |v: &mut NetViewer| v.copy(&copied)));
            d.plain(String::new());
            let shared: Rc<str> = Rc::from(text.as_str());
            for para in text.split('\n') {
                for (i, part) in wrap_cells(para, w).into_iter().enumerate() {
                    d.add(part, Rc::clone(&shared), 0, i > 0);
                }
            }
        };
        let headers = |d: &mut DetailSink, title: &str, list: &[HeaderPair]| {
            let text: Vec<String> = list.iter().map(|h| format!("{}: {}", h.name, h.value)).collect();
            let heading = format!("{SGR_DIM}{}{SGR_RESET}", title.to_uppercase());
            if list.is_empty() {
                d.plain(heading);
                d.plain("—".to_string());
                d.plain(String::new());
                return;
            }
            let joined = text.join("\n");
            d.button(&heading, &format!("Copy {title}"), Rc::new(move |v: &mut NetViewer| v.copy(&joined)));
            let name_w = 28.min(w / 3);
            for h in list {
                let value: Rc<str> = Rc::from(h.value.as_str());
                for (i, part) in wrap_cells(&h.value, 1.max(w - name_w - 1)).into_iter().enumerate() {
                    let mut head = " ".repeat((name_w + 1).max(0) as usize);
                    if i == 0 {
                        head = format!("{}{}{SGR_RESET} ", *SGR_CYAN, fit(&sanitize(&h.name), name_w));
                    }
                    d.add(head + &part, Rc::clone(&value), name_w + 1, i > 0);
                }
            }
            d.plain(String::new());
        };
        let clock = |at: &GoTime| go_time::format(&go_time::local(at), "15:04:05");

        match self.tab {
            TAB_OVERVIEW => {
                let mut status = "—".to_string();
                if !t.error.is_empty() {
                    status = t.error.clone();
                } else if let Some(code) = t.status_code {
                    status = code.to_string();
                }
                let mut content_type = t.response_content_type.clone();
                if content_type.is_empty() {
                    content_type = "—".to_string();
                }
                d.field("URL", &t.url);
                d.field("Method", &t.method);
                d.field("Status", &status);
                d.field("Content-Type", &content_type);
                d.field("Request size", &format_net_size(t.request_bytes));
                d.field("Response size", &format_net_size(t.response_bytes));
                d.field("Duration", &format_net_duration(t.duration()));
            }
            TAB_HEADERS => {
                headers(&mut d, "Request Headers", &t.display_request_headers());
                headers(&mut d, "Response Headers", &t.display_response_headers());
            }
            TAB_REQUEST => body(&mut d, true),
            TAB_RESPONSE => body(&mut d, false),
            TAB_TIMING => {
                let mut finished = "—".to_string();
                if let Some(at) = &t.finished_at {
                    finished = clock(at);
                }
                d.field("Started", &clock(&t.started_at));
                d.field("Time to first byte", &format_net_duration(t.ttfb()));
                d.field("Finished", &finished);
                d.field("Total duration", &format_net_duration(t.duration()));
            }
            _ => {}
        }
        (d.lines, d.meta)
    }

    /// detail_column draws the detail pane w cells wide and n rows tall: the request and the close
    /// button, the tabs, then the open tab's content.
    pub fn detail_column(&mut self, w: i64, n: i64) -> Vec<String> {
        let mut out: Vec<String> = Vec::with_capacity(n.max(0) as usize);
        let selected = self.selected();
        let mut x = self.list_w + 1; // the pane's first column on screen
        if self.list_w > 0 {
            x += 1;
        }
        (self.close_x0, self.close_x1) = (0, 0);
        self.tab_hits.clear();
        let dc = &mut self.detail_content;
        (dc.detail_meta, dc.detail_drawn, dc.detail_text) = (Vec::new(), Vec::new(), Vec::new());
        dc.detail_x = x + 1;
        if w < ESC_CLOSE.len() as i64 + 4 {
            while (out.len() as i64) < n {
                out.push(String::new());
            }
            return out;
        }
        let mut title = String::new();
        if let Some(t) = &selected {
            title = format!("{} {}", t.method, sanitize(&t.path()));
        }
        // The title is in the accent while the detail has the keys.
        let (label, mut title_style) = (ESC_CLOSE, SGR_BOLD.to_string());
        if self.detail_focus {
            title_style = SECTION_STYLE.to_string();
        }
        let title_w = w - label.len() as i64 - 2;
        (self.close_x0, self.close_x1) = (x + 1 + title_w, x + title_w + label.len() as i64);
        out.push(format!(" {title_style}{}{SGR_RESET}{} ", fit(&title, title_w), close_button(label)));

        let mut tabs = String::new();
        let mut used: i64 = 1;
        tabs.push(' ');
        // A strip too narrow for every tab starts late enough to keep the active tab in view.
        let (mut first, mut through) = (0_i64, 1_i64);
        let upto = (self.tab + 1).min(NET_TABS.len() as i64).max(0) as usize;
        for name in &NET_TABS[..upto] {
            through += name.len() as i64 + 3;
        }
        while first < self.tab && through > w {
            through -= NET_TABS.get(first as usize).map_or(0, |name| name.len() as i64) + 3;
            first += 1;
        }
        for (i, name) in NET_TABS.iter().enumerate() {
            let i = i as i64;
            if i < first {
                continue;
            }
            let name_len = name.len() as i64;
            if used + name_len + 3 > w {
                break;
            }
            let mut style = String::new();
            if i == self.tab {
                style = format!("{SGR_BOLD}{SGR_REV}");
            }
            tabs.push_str(&format!("{style} {name} {SGR_RESET} "));
            self.tab_hits.push(Hit {
                x0: x + used,
                x1: x + used + name_len + 1,
                act: Rc::new(move |v: &mut NetViewer| v.set_tab(i)),
            });
            used += name_len + 3;
        }
        // Copy cURL sits at the row's right end, as in the app, when the tabs leave it room.
        let curl = " Copy cURL ";
        let curl_len = curl.len() as i64;
        if let Some(t) = &selected
            && used + curl_len < w
        {
            let gap = w - used - curl_len - 1;
            tabs.push_str(&format!("{}{} ", " ".repeat(gap.max(0) as usize), close_button(curl)));
            let t = t.clone();
            self.tab_hits.push(Hit {
                x0: x + used + gap,
                x1: x + used + gap + curl_len - 1,
                act: Rc::new(move |v: &mut NetViewer| v.copy_curl(&t)),
            });
            used = w;
        }
        out.push(tabs + &" ".repeat(0.max(w - used) as usize));
        out.push(" ".repeat(w.max(0) as usize));

        self.detail_content.detail_first = self.list_top - 1 + out.len() as i64;
        let room = n - out.len() as i64;
        match &selected {
            None => {
                out.push(format!(" {SGR_DIM}{}{SGR_RESET}", fit("Select a request to inspect it.", w - 1)));
            }
            Some(t) => {
                let (lines, meta) = self.detail_lines(t, w - 2);
                let text: Vec<String> = lines.iter().map(|line| strip_sgr(line)).collect();
                out.extend(self.detail_content.detail_rows(lines, meta, w, room));
                self.detail_content.detail_text = text;
            }
        }
        while (out.len() as i64) < n {
            out.push(" ".repeat(w.max(0) as usize));
        }
        out
    }

    /// status_bar is the app's: a dot for the capture, the request count, and the device at the
    /// right, with Help beside it.
    pub fn status_bar(&mut self, cols: i64) -> String {
        if cols < 2 {
            return String::new();
        }
        let mut dot = SGR_DIM.to_string();
        if self.state.is_running {
            dot = SGR_GREEN.to_string();
        }
        let count = clip(&format!("{} requests", self.txns.len()), 0.max(cols - 2));
        let used = 2 + cell_width(&count);
        let name = clip(&sanitize(&self.device.display_model()), 0.max(cols - used - 2));
        const HELP: &str = "Help";
        const GAP: i64 = 3;
        let help_len = HELP.len() as i64;
        let mut button = String::new();
        (self.help_x0, self.help_x1) = (0, 0);
        if cols - used - cell_width(&name) - help_len - GAP >= 2 {
            button = format!("{SGR_UNDER}{HELP}{SGR_RESET}{}", " ".repeat(GAP as usize));
            self.help_x0 = cols - cell_width(&name) - GAP - help_len + 1;
            self.help_x1 = self.help_x0 + help_len - 1;
        }
        let pad =
            " ".repeat(0.max(cols - used - cell_width(&name) - cell_width(&strip_sgr(&button))) as usize);
        format!("{dot}●{SGR_RESET} {SGR_DIM}{count}{SGR_RESET}{pad}{button}{SGR_DIM}{name}{SGR_RESET}")
    }
}

/// DetailSink collects detail_lines' content: the lines and what each holds (Go's add, plain,
/// field and button closures).
struct DetailSink {
    lines: Vec<String>,
    meta: Vec<DetailLine<NetAct>>,
    w: i64,
    label_w: i64,
}

impl DetailSink {
    /// add appends a content line. value is what the line shows part of (a field's value, a
    /// body), value_x the cell it starts at, and cont marks a line a long value wrapped onto.
    fn add(&mut self, line: String, value: Rc<str>, value_x: i64, cont: bool) {
        self.lines.push(line);
        self.meta.push(DetailLine { value, value_x, cont, ..Default::default() });
    }

    fn plain(&mut self, line: String) {
        self.add(line, Rc::from(""), 0, false);
    }

    fn field(&mut self, label: &str, value: &str) {
        let shared: Rc<str> = Rc::from(value);
        let label_w = self.label_w;
        for (i, part) in wrap_cells(value, 1.max(self.w - label_w)).into_iter().enumerate() {
            let mut head = " ".repeat(label_w.max(0) as usize);
            if i == 0 {
                head = format!("{SGR_DIM}{}{SGR_RESET}", fit(&label.to_uppercase(), label_w));
            }
            self.add(head + &part, Rc::clone(&shared), label_w, i > 0);
        }
    }

    /// button puts a copy button at the right of a line that starts with left, in the style of
    /// the popups' close button.
    fn button(&mut self, left: &str, label: &str, act: NetAct) {
        let w = self.w;
        let label = format!(" {label} ");
        let label_len = label.len() as i64;
        let mut left = left.to_string();
        let mut room = w - cell_width(&strip_sgr(&left)) - label_len;
        if room < 1 {
            (left, room) = (String::new(), 0.max(w - label_len));
        }
        let left_w = cell_width(&strip_sgr(&left));
        self.plain(format!("{left}{}{}", " ".repeat(room.max(0) as usize), close_button(&label)));
        if let Some(last) = self.meta.last_mut() {
            (last.act, last.x0, last.x1) = (Some(act), room + left_w, w - 1);
        }
    }
}

/// nanos is a time difference in nanoseconds, saturating as Go's time.Duration does.
fn nanos(d: chrono::TimeDelta) -> i64 {
    d.num_nanoseconds().unwrap_or(if d < chrono::TimeDelta::zero() { i64::MIN } else { i64::MAX })
}

/// net_write_file is os.WriteFile with mode 0644. An error reads as Go's PathError:
/// "open <path>: <errno text>" or "write <path>: <errno text>".
pub fn net_write_file(path: &str, data: &[u8]) -> Res<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let path_err = |op: &str, e: &std::io::Error| -> AnyError {
        format!("{op} {path}: {}", crate::rpc::go_errno_text(e)).into()
    };
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o644)
        .open(path)
        .map_err(|e| path_err("open", &e))?;
    f.write_all(data).map_err(|e| path_err("write", &e))?;
    Ok(())
}

/// decode_txns reads network.transactions as Go's json.Unmarshal into a []netTransaction does.
/// A field of another type than expected does not stop the decode: it keeps its zero value (a
/// pointer field points to a zero value), and the other fields and elements still decode. An
/// element that is not an object is a zero transaction. The first error comes back with them.
pub fn decode_txns(raw: &str) -> (Vec<NetTransaction>, Option<AnyError>) {
    let err = match unmarshal::<Vec<NetTransaction>>(raw) {
        Ok(txns) => return (txns, None),
        Err(e) => e,
    };
    let Ok(serde_json::Value::Array(items)) = unmarshal::<serde_json::Value>(raw) else {
        // a syntax error, or a value that is not an array: Go decodes nothing
        return (Vec::new(), Some(err));
    };
    (items.into_iter().map(lenient_txn).collect(), Some(err))
}

/// json_key_eq is encoding/json's key match: ASCII letters ignore case, and the Kelvin sign and
/// the long s fold to K and S.
fn json_key_eq(a: &str, b: &str) -> bool {
    fn fold(c: char) -> char {
        match c {
            '\u{212A}' => 'k',
            '\u{017F}' => 's',
            c => c.to_ascii_lowercase(),
        }
    }
    a.chars().map(fold).eq(b.chars().map(fold))
}

/// decodes_alone reports whether one key and its value decode into a T without an error.
fn decodes_alone<T: serde::de::DeserializeOwned + Default>(key: &str, val: &serde_json::Value) -> bool {
    let mut one = serde_json::Map::new();
    one.insert(key.to_string(), val.clone());
    unmarshal::<T>(&serde_json::Value::Object(one).to_string()).is_ok()
}

/// lenient_txn is one element of a []netTransaction as Go fills it when a field has the wrong type.
fn lenient_txn(v: serde_json::Value) -> NetTransaction {
    use serde_json::Value;
    let Value::Object(obj) = v else { return NetTransaction::default() };
    let mut keep = serde_json::Map::new();
    for (key, val) in obj {
        if decodes_alone::<NetTransaction>(&key, &val) {
            keep.insert(key, val);
            continue;
        }
        let is = |name: &str| json_key_eq(&key, name);
        if is("requestHeaders") || is("responseHeaders") {
            if let Value::Array(hs) = val {
                keep.insert(key, Value::Array(hs.into_iter().map(lenient_header).collect()));
            }
        } else if is("callStack") {
            if let Value::Array(frames) = val {
                let frames =
                    frames.into_iter().map(|f| if f.is_string() { f } else { Value::String(String::new()) });
                keep.insert(key, Value::Array(frames.collect()));
            }
        } else if is("statusCode") {
            // Go allocates the *int before it finds the type mismatch.
            keep.insert(key, Value::from(0));
        } else if is("responseReceivedAt") || is("finishedAt") {
            // the same for a *time.Time: it points to the zero time
            keep.insert(key, Value::String(go_time::format(&go_zero_time(), go_time::RFC3339_NANO)));
        }
        // any other field keeps its zero value
    }
    unmarshal::<NetTransaction>(&Value::Object(keep).to_string()).unwrap_or_default()
}

/// lenient_header is one element of a []headerPair as Go fills it: a field of the wrong type is
/// "", and an element that is not an object is a zero headerPair.
fn lenient_header(v: serde_json::Value) -> serde_json::Value {
    let serde_json::Value::Object(obj) = v else { return serde_json::Value::Object(serde_json::Map::new()) };
    let keep = obj.into_iter().filter(|(k, val)| decodes_alone::<HeaderPair>(k, val)).collect();
    serde_json::Value::Object(keep)
}

impl Screen for NetViewer {
    fn handle_event(&mut self, ev: Event) {
        let txns_topic = format!("net.txns.{}", self.id);
        let state_topic = format!("net.state.{}", self.id);
        if ev.topic == txns_topic {
            if !self.clearing
                && let Ok(batch) = ev.decode::<Vec<NetTransaction>>()
            {
                self.upsert(&batch);
            }
        } else if ev.topic == state_topic {
            if let Ok(st) = ev.decode::<NetState>() {
                self.state = st;
            }
        } else if ev.topic == "overrides.state" {
            if let Ok(ov) = ev.decode::<OverridesState>() {
                self.set_overrides(ov);
            }
        } else if ev.topic == "network.mode" {
            if let Ok(st) = ev.decode::<NetModeState>() {
                self.set_mode(&st);
            }
        } else if ev.topic == "events.dropped" {
            let Ok(note) = ev.decode::<DroppedNote>() else { return };
            if note.topic == txns_topic {
                self.resync();
            } else if note.topic == state_topic {
                // network.open on an open capture returns its state and changes nothing.
                let c = self.p.client();
                let params = serde_json::json!({ "id": self.id, "device": self.device, "autoStart": false });
                let me = self.me.clone();
                let (cc, id, topics) = (self.p.client(), self.id.clone(), self.topics());
                self.p.go(
                    move || c.call_timeout::<NetOpenInfo>("network.open", params, SYNC_TIMEOUT),
                    move |r| {
                        if let Ok(info) = r {
                            let ran = with_mut(&me, |v| {
                                if v.left {
                                    v.go_close_remote(); // the call may have recreated a capture closed meanwhile
                                    return;
                                }
                                v.state = info.state;
                            });
                            if !ran {
                                // The viewer is gone, so it has left: close what the call may
                                // have recreated.
                                std::thread::spawn(move || close_remote_on(&cc, &id, &topics));
                            }
                        }
                    },
                );
            } else if note.topic == "overrides.state" {
                let c = self.p.client();
                let me = self.me.clone();
                self.p.go(
                    move || c.call_timeout::<OverridesState>("overrides.state", (), SYNC_TIMEOUT),
                    move |r| {
                        if let Ok(ov) = r {
                            with_mut(&me, |v| v.set_overrides(ov));
                        }
                    },
                );
            } else if note.topic == "network.mode" {
                self.refetch_mode();
            }
        }
    }

    /// handle_key: see help_keys for the list. In the filter field, Enter or Esc leaves it.
    fn handle_key(&mut self, k: &[u8]) -> bool {
        // Ctrl-C quits, except in the editor, where it copies and quitting would drop the draft.
        if k == [0x03] && self.focus != NetFocus::NetEditor {
            return true;
        }
        if let Some(m) = parse_mouse(k) {
            self.mouse(m);
            return false;
        }
        self.saved.clear();
        match self.focus {
            NetFocus::NetOverrides | NetFocus::NetEditor => {
                self.overrides_key(k);
                return false;
            }
            NetFocus::NetMenu => {
                self.menu_key(k);
                return false;
            }
            NetFocus::NetHelp => {
                if is_esc(k) || is_enter(k) || k == b"q" || k == b"?" {
                    self.focus = NetFocus::NetList;
                }
                return false;
            }
            NetFocus::NetSearch => {
                if is_enter(k) || is_esc(k) {
                    self.focus = NetFocus::NetList;
                } else if self.filter.handle(k) {
                    self.refilter();
                }
                return false;
            }
            NetFocus::NetApps => {
                let (pkg, done) = self.apps.key(k);
                if !pkg.is_empty() {
                    self.focus = NetFocus::NetList;
                    self.set_target(&pkg);
                } else if done {
                    self.focus = NetFocus::NetList;
                }
                return false;
            }
            NetFocus::NetList => {}
        }
        let row = self.selected_row();
        if self.detail && self.detail_focus && self.detail_key(k) {
            return false;
        }
        let c = if k.len() == 1 { k[0] } else { 0 };
        if k == b"\x1b[1;2A" {
            // Shift+Up, Down, PgUp and PgDn extend the selection
            self.extend_to(0.max(row - 1));
        } else if k == b"\x1b[1;2B" {
            self.extend_to(row + 1);
        } else if k == b"\x1b[5;2~" {
            self.extend_to(0.max(row - 1.max(self.list_rows)));
        } else if is_shift_page_down(k) {
            self.extend_to(row + 1.max(self.list_rows));
        } else if is_page_up(k) {
            self.page(-1);
        } else if is_page_down(k) {
            self.page(1);
        } else if is_arrow_right(k) && self.detail {
            self.detail_focus = true;
        } else if is_up(k) && self.shows_chooser() {
            self.chooser_row = 0.max(self.chooser_row - 1);
        } else if is_down(k) && self.shows_chooser() {
            self.chooser_row = clamp_index(self.chooser_row + 1, self.chooser_sources().len() as i64);
        } else if is_up(k) {
            self.select_row(0.max(row - 1));
        } else if is_down(k) {
            self.select_row(row + 1);
        } else if is_enter(k) {
            if self.shows_chooser() {
                self.choose(self.chooser_row);
            } else if row < 0 {
                self.select_row(self.visible.len() as i64 - 1);
                self.open_detail(true);
            } else {
                self.open_detail(true);
            }
        } else if is_esc(k) {
            if self.detail {
                self.close_detail();
            } else if self.range_set {
                self.range_set = false;
                self.refilter();
            } else if let Some(back) = self.back.clone() {
                self.leave(false);
                back();
            }
        } else if k == b"\x1b[Z" {
            // Shift-Tab
            self.set_tab(self.tab - 1);
        } else if k.len() != 1 {
        } else if c == b'\t' {
            self.set_tab(self.tab + 1);
        } else if (b'1'..=b'5').contains(&c) && self.detail {
            self.set_tab((c - b'1') as i64);
        } else if c == b'q' {
            return true;
        } else if c == b'G' {
            // back to following new requests
            (self.selected_id, self.anchor_id, self.scrolled) = (String::new(), String::new(), false);
        } else if c == b' ' || c == b'p' {
            self.toggle();
        } else if c == b'c' {
            self.clear();
        } else if c == b'a' {
            self.open_apps();
        } else if c == b'b' {
            self.open_browser();
        } else if c == b'/' {
            self.focus = NetFocus::NetSearch;
        } else if c == b'S' || c == b'e' {
            self.export_har();
        } else if c == b'o' {
            self.open_overrides_list();
        } else if c == b'P' {
            self.toggle_master();
        } else if c == b'O' {
            if let Some(t) = self.selected() {
                self.override_request(&t, false);
            }
        } else if c == b'm' {
            if let Some(t) = self.selected()
                && row >= 0
            {
                let y = self.list_top + row - self.top;
                self.open_row_menu(&t, 8, y);
            }
        } else if c == b'C' || c == b'y' {
            self.copy_body();
        } else if c == b'u' {
            if let Some(t) = self.selected() {
                self.copy_curl(&t);
            }
        } else if c == 0x7f || c == 0x08 {
            // Backspace
            self.remove_selected();
        } else if c == b'R' {
            self.relaunch();
        } else if c == b'M' {
            self.open_mode_menu();
        } else if c == b'I' {
            self.install_ca();
        } else if c == b'x' && self.shows_setup_banner() {
            self.dismiss_setup();
        } else if c == b'B' && self.setup.offer_reboot {
            self.reboot_simulator();
        } else if c == b'?' {
            self.focus = NetFocus::NetHelp;
        }
        false
    }

    fn draw(&mut self) {
        let (rows, cols) = term_size();
        if self.focus == NetFocus::NetApps {
            paint_rows(&self.apps.frame(rows, cols));
            return;
        }
        let mut frame: Vec<String> = Vec::new();

        frame.extend(self.toolbar(cols, toolbar_rows(rows)));
        // Under the toolbar: a failed call, the capture's status line (the agent's progress and
        // errors), or where the last export went.
        if !self.err.is_empty() {
            frame.push(format!("{}{}{SGR_RESET}", *SGR_RED, fit(&sanitize(&self.err), cols)));
        } else if !self.state.status_message.is_empty() {
            frame.push(format!("{SGR_DIM}{}{SGR_RESET}", fit(&sanitize(&self.state.status_message), cols)));
        } else if !self.saved.is_empty() {
            frame.push(format!(
                "{}{}{SGR_RESET}",
                *SGR_GREEN,
                fit(&format!("↓ {}", sanitize(&self.saved)), cols)
            ));
        }
        self.banner_hits.clear();
        if self.shows_banner() {
            let top = frame.len() as i64 + 1;
            frame.extend(self.banner(cols, rows >= 24, top));
        }
        if self.shows_setup_banner() {
            frame.extend(self.setup_banner(cols));
        }

        // The timeline, in a pane tall enough to spare it the rows.
        (self.timeline_top, self.timeline_cols) = (0, cols);
        if rows >= 24 {
            let strip = self.timeline(cols);
            if !strip.is_empty() {
                self.timeline_top = frame.len() as i64 + 1;
                frame.extend(strip);
            }
        }

        // The list, with the detail pane beside it when open.
        self.list_w = cols;
        if self.detail {
            self.list_w = 40.max(cols * 9 / 20);
            if cols - self.list_w < 30 {
                // too narrow to split: the detail takes the pane
                self.list_w = 0;
            }
        }
        self.list_top = frame.len() as i64 + 2;
        self.list_rows = 1.max(rows - frame.len() as i64 - 2);
        let list = self.list_column(self.list_w, self.list_rows + 1);
        if !self.detail {
            frame.extend(list);
        } else {
            let detail = self.detail_column(cols - self.list_w - 1, self.list_rows + 1);
            for (i, d) in detail.iter().enumerate() {
                let mut left = String::new();
                if self.list_w > 0 {
                    left = format!("{}{}│{SGR_RESET}", list.get(i).map_or("", String::as_str), *BORDER_STYLE);
                }
                frame.push(left + d);
            }
        }
        frame.push(self.status_bar(cols));

        if self.focus == NetFocus::NetHelp {
            let box_ = keys_box(&self.help_keys(), rows, cols);
            if let Some(first) = box_.first() {
                let left = 0.max((cols - cell_width(&strip_sgr(first))) / 2);
                frame = overlay(frame, &box_, 0.max((rows - box_.len() as i64) / 2), left);
            }
        } else if self.focus == NetFocus::NetMenu && self.menu.is_some() {
            if let Some(menu) = &mut self.menu {
                let box_ = menu.box_(rows, cols);
                frame = overlay(frame, &box_, menu.top - 1, menu.left - 1);
            }
        } else if self.focus == NetFocus::NetOverrides || self.focus == NetFocus::NetEditor {
            let (box_, top, left) = self.overrides_box(rows, cols);
            frame = overlay(frame, &box_, top, left);
        }
        let frame = self.snack.over(frame, rows, cols);
        paint_rows(&frame);
    }

    /// leave closes the capture: left open, the agent stays attached and rules keep diverting the
    /// app's requests until jacad's orphan reaper runs.
    fn leave(&mut self, wait: bool) {
        self.left = true;
        if !self.opened {
            return;
        }
        self.opened = false;
        self.p.set_live("", "");
        if wait {
            self.close_remote();
        } else {
            self.go_close_remote();
        }
    }

    /// takes_shift_enter is overridesui.go's: the inherent NetViewer::takes_shift_enter that
    /// overridesui.rs defines (an inherent method wins over this one in the path below).
    fn takes_shift_enter(&self) -> bool {
        NetViewer::takes_shift_enter(self)
    }
}

pub fn is_arrow_left(k: &[u8]) -> bool {
    k == b"\x1b[D" || k == b"\x1bOD"
}

pub fn is_arrow_right(k: &[u8]) -> bool {
    k == b"\x1b[C" || k == b"\x1bOC"
}

/// OverrideBadge is the request's override mark and why (NetworkSessionView.overrideBadge):
/// applied by a rule, about to be, or matched by a rule that can't run here.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OverrideBadge {
    /// "", "applied", "willApply" or "blocked"
    pub kind: String,
    /// the rule's name, or why it is blocked
    pub text: String,
}

/// DetailLine is one line of the detail content: the value it shows part of (empty for a
/// heading or a button), where the value starts on the line, whether a long value wrapped onto
/// it, and for a button what a click on its cells x0..x1 does. Lines with the same group (other
/// than 0) show one value that has line breaks of its own: a double click selects them all.
///
/// `A` is the owner's action type (NetAct in the network viewer); act is None on a line that is
/// not a button.
#[derive(Clone)]
pub struct DetailLine<A> {
    /// Rc<str>: every wrapped line of a value shares it, as Go's strings do (a huge database
    /// cell must not be copied once per line).
    pub value: Rc<str>,
    pub value_x: i64,
    pub cont: bool,
    pub group: i64,
    pub act: Option<A>,
    pub x0: i64,
    pub x1: i64,
}

impl<A> Default for DetailLine<A> {
    fn default() -> Self {
        DetailLine { value: Rc::from(""), value_x: 0, cont: false, group: 0, act: None, x0: 0, x1: 0 }
    }
}

/// DetailSel is the text selected in the detail content, from the cell the drag began on to the
/// one it is on: line indexes into the content and cells of a line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DetailSel {
    pub on: bool,
    pub dragging: bool,
    pub line0: i64,
    pub col0: i64,
    pub line1: i64,
    pub col1: i64,
}

impl DetailSel {
    /// ordered is the selection's ends, the earlier first: (l0, c0, l1, c1).
    pub fn ordered(&self) -> (i64, i64, i64, i64) {
        if self.line0 < self.line1 || (self.line0 == self.line1 && self.col0 <= self.col1) {
            return (self.line0, self.col0, self.line1, self.col1);
        }
        (self.line1, self.col1, self.line0, self.col0)
    }

    /// span is the cells of line i the selection covers, (from, to); None when it covers none.
    /// The padding before the part of a value that wrapped onto the line is never part of it.
    pub fn span<A>(&self, i: i64, meta: &[DetailLine<A>]) -> Option<(i64, i64)> {
        if !self.on || i < 0 || i >= meta.len() as i64 {
            return None;
        }
        let (l0, c0, l1, c1) = self.ordered();
        if i < l0 || i > l1 {
            return None;
        }
        let (mut from, mut to) = (0, 1_i64 << 30);
        if i == l0 {
            from = c0;
        }
        if i == l1 {
            to = c1 + 1;
        }
        if let Some(line) = meta.get(i as usize)
            && line.cont
        {
            from = from.max(line.value_x);
        }
        if from < to { Some((from, to)) } else { None }
    }
}

/// cell_slice is the part of s in cells from..to (to excluded).
pub fn cell_slice(s: &str, from: i64, to: i64) -> String {
    let mut b = String::new();
    let (mut at, mut prev) = (0, 0);
    for r in s.chars() {
        let w = width_after(r, prev);
        if at >= from && at + w <= to {
            b.push(r);
        }
        at += w;
        prev = rune_width(r);
    }
    b
}

/// DetailContent is the content of a detail pane as last drawn and the text selected in it with
/// the mouse. The network and database viewers both hold one (Go embeds it; Rust keeps it in a
/// `detail_content` field). `A` is the owner's action type, for the buttons on its lines and the
/// Copy menu detail_menu builds.
#[derive(Clone)]
pub struct DetailContent<A> {
    /// the first content line drawn
    pub detail_top: i64,
    /// the content's lines: their values and buttons,
    pub detail_meta: Vec<DetailLine<A>>,
    /// and the lines as drawn
    pub detail_drawn: Vec<String>,
    /// their text without styles, where a viewer keeps it
    pub detail_text: Vec<String>,
    /// the screen row of the first content line
    pub detail_first: i64,
    /// the screen column of a content line's first cell
    pub detail_x: i64,
    /// the content rows on screen
    pub detail_room: i64,
    /// the text selected in the content
    pub dsel: DetailSel,
    /// the last press on the content, and its line,
    pub last_press: GoTime,
    /// for a double click
    pub last_line: i64,
}

impl<A> Default for DetailContent<A> {
    fn default() -> Self {
        DetailContent {
            detail_top: 0,
            detail_meta: Vec::new(),
            detail_drawn: Vec::new(),
            detail_text: Vec::new(),
            detail_first: 0,
            detail_x: 0,
            detail_room: 0,
            dsel: DetailSel::default(),
            last_press: go_zero_time(),
            last_line: 0,
        }
    }
}

impl<A: Clone> DetailContent<A> {
    /// selected_detail_text is the selection as text: a value that wrapped over several lines
    /// comes back in one piece, and other lines are separated by a line break.
    pub fn selected_detail_text(&self) -> String {
        if !self.dsel.on {
            return String::new();
        }
        let (l0, _, l1, _) = self.dsel.ordered();
        let mut b = String::new();
        let mut i = 0.max(l0);
        while i <= l1 && i < self.detail_drawn.len() as i64 && i < self.detail_meta.len() as i64 {
            let at = i as usize;
            let Some((from, to)) = self.dsel.span(i, &self.detail_meta) else {
                i += 1;
                continue;
            };
            if !b.is_empty() && !self.detail_meta[at].cont {
                b.push('\n');
            }
            let mut part = cell_slice(&strip_sgr(&self.detail_drawn[at]), from, to);
            if i == l1 || at + 1 >= self.detail_meta.len() || !self.detail_meta[at + 1].cont {
                part = part.trim_end_matches(' ').to_string();
            }
            b.push_str(&part);
            i += 1;
        }
        b
    }

    /// detail_at is the content line and cell under the pointer, kept inside the content:
    /// (line, col).
    pub fn detail_at(&self, m: MouseEvent) -> (i64, i64) {
        let line = 0.max((m.y - self.detail_first + self.detail_top).min(self.detail_meta.len() as i64 - 1));
        (line, 0.max(m.x - self.detail_x))
    }

    /// detail_press is a left press on the detail content: a button is pressed, a second press on
    /// the same line selects and copies its whole value, and anything else starts a selection
    /// that a drag extends. copy is what copies a text.
    ///
    /// The pressed button's act comes back for the owner to run (Go called it here); copy gets
    /// the text at once, so the owner can collect it and copy once this returns.
    pub fn detail_press(&mut self, m: MouseEvent, mut copy: impl FnMut(&str)) -> Option<A> {
        let n = self.detail_meta.len() as i64;
        if m.y < self.detail_first || n == 0 || m.y - self.detail_first + self.detail_top >= n {
            self.dsel = DetailSel::default();
            return None;
        }
        let (line, col) = self.detail_at(m);
        let at = line as usize;
        let l = self.detail_meta.get(at)?;
        if let Some(act) = &l.act {
            let mut pressed = None;
            if col >= l.x0 && col <= l.x1 {
                pressed = Some(act.clone());
            }
            self.dsel = DetailSel::default();
            return pressed;
        }
        let now = go_now_mono();
        let double =
            line == self.last_line && sub_time(&now, &self.last_press) < chrono::TimeDelta::milliseconds(400);
        (self.last_press, self.last_line) = (now, line);
        if double && !self.detail_meta[at].value.is_empty() {
            let (mut first, mut last) = (at, at);
            while first > 0 && self.detail_meta[first].cont {
                first -= 1;
            }
            while last + 1 < self.detail_meta.len() && self.detail_meta[last + 1].cont {
                last += 1;
            }
            // A value with line breaks of its own: all of its lines.
            let group = self.detail_meta[at].group;
            if group != 0 {
                while first > 0 && self.detail_meta[first - 1].group == group {
                    first -= 1;
                }
                while last + 1 < self.detail_meta.len() && self.detail_meta[last + 1].group == group {
                    last += 1;
                }
            }
            self.dsel = DetailSel {
                on: true,
                dragging: false,
                line0: first as i64,
                col0: self.detail_meta[first].value_x,
                line1: last as i64,
                col1: 1 << 29,
            };
            copy(&self.detail_meta[at].value);
            return None;
        }
        self.dsel = DetailSel { on: true, dragging: true, line0: line, col0: col, line1: line, col1: col };
        None
    }

    /// detail_drag extends the selection to the pointer, scrolling when it leaves the content, and
    /// on release copies what is selected. A press released where it began selects nothing.
    pub fn detail_drag(&mut self, m: MouseEvent, released: bool, mut copy: impl FnMut(&str)) {
        if !released {
            if m.y < self.detail_first {
                self.detail_top = 0.max(self.detail_top - 1);
            } else if m.y >= self.detail_first + self.detail_room {
                self.detail_top += 1;
            }
            (self.dsel.line1, self.dsel.col1) = self.detail_at(m);
            return;
        }
        self.dsel.dragging = false;
        if self.dsel.line0 == self.dsel.line1 && self.dsel.col0 == self.dsel.col1 {
            self.dsel = DetailSel::default();
            return;
        }
        self.last_press = go_zero_time(); // a drag is not the first half of a double click
        let text = self.selected_detail_text();
        if !text.is_empty() {
            copy(&text);
        }
    }

    /// detail_menu is a right click on the detail content: Copy for the value under the pointer,
    /// or for the selection when the click is on it. None when there is nothing to copy there.
    /// copy turns the text into the menu item's action.
    pub fn detail_menu(&self, m: MouseEvent, copy: impl FnOnce(String) -> A) -> Option<PopupMenu<A>> {
        let n = self.detail_meta.len() as i64;
        if m.y < self.detail_first || n == 0 || m.y - self.detail_first + self.detail_top >= n {
            return None;
        }
        let (line, _) = self.detail_at(m);
        let mut text = self.detail_meta.get(line as usize)?.value.to_string();
        if self.dsel.span(line, &self.detail_meta).is_some() {
            text = self.selected_detail_text();
        }
        if text.is_empty() {
            return None;
        }
        Some(PopupMenu {
            x: m.x,
            y: m.y,
            items: vec![MenuItem { label: "Copy".to_string(), act: Some(copy(text)) }],
            ..Default::default()
        })
    }

    /// detail_rows draws the content lines w cells wide in at most room rows, from detail_top,
    /// with the selected text reversed, and records them for the mouse. Each row is a space and
    /// the line, filled out to w cells. Only the lines on screen are looked at, so the content can
    /// be long.
    pub fn detail_rows(
        &mut self,
        lines: Vec<String>,
        meta: Vec<DetailLine<A>>,
        w: i64,
        room: i64,
    ) -> Vec<String> {
        (self.detail_meta, self.detail_drawn, self.detail_text, self.detail_room) =
            (meta, lines, Vec::new(), room);
        self.detail_top = 0.max(self.detail_top.min(self.detail_drawn.len() as i64 - room));
        let mut out = Vec::new();
        let mut i = self.detail_top;
        while i < self.detail_drawn.len() as i64 && (out.len() as i64) < room {
            let mut row = self.detail_drawn[i as usize].clone();
            if cell_width(&strip_sgr(&row)) > w - 1 {
                // a line the pane is too narrow for, plain and cut
                row = clip(&strip_sgr(&row), w - 1);
            }
            if let Some((from, to)) = self.dsel.span(i, &self.detail_meta) {
                // the selected part, reversed
                let text = strip_sgr(&row);
                row = cell_slice(&text, 0, from)
                    + SGR_REV
                    + &cell_slice(&text, from, to)
                    + SGR_RESET
                    + &cell_slice(&text, to, cell_width(&text));
            }
            out.push(format!(" {}", pad_styled(&row, w - 1)));
            i += 1;
        }
        out
    }
}

/// BarBuilder lays a toolbar out left to right, one or three rows tall, recording what each
/// span does when clicked. `A` is the owner's action type.
pub struct BarBuilder<A> {
    pub top: String,
    pub mid: String,
    pub bottom: String,
    pub used: i64,
    pub cols: i64,
    pub tall: bool,
    pub hits: Vec<Hit<A>>,
    /// the cells each side of a chip's label; 0 for the height's default
    pub chip_padding: i64,
}

impl<A> Default for BarBuilder<A> {
    fn default() -> Self {
        BarBuilder {
            top: String::new(),
            mid: String::new(),
            bottom: String::new(),
            used: 0,
            cols: 0,
            tall: false,
            hits: Vec::new(),
            chip_padding: 0,
        }
    }
}

impl<A> BarBuilder<A> {
    pub fn pad(&self) -> i64 {
        if self.chip_padding > 0 {
            return self.chip_padding;
        }
        if self.tall {
            return 3;
        }
        2
    }

    /// chip_width is the width a chip with this label takes.
    pub fn chip_width(&self, label: &str) -> i64 {
        cell_width(label) + 2 * self.pad()
    }

    pub fn add(&mut self, w: i64, top: &str, mid: &str, bottom: &str, act: Option<A>) {
        let gap = " ".repeat(self.used.clamp(0, 1) as usize);
        self.top.push_str(&gap);
        self.top.push_str(top);
        self.mid.push_str(&gap);
        self.mid.push_str(mid);
        self.bottom.push_str(&gap);
        self.bottom.push_str(bottom);
        self.used += gap.len() as i64 + w;
        if let Some(act) = act {
            self.hits.push(Hit { x0: self.used - w + 1, x1: self.used, act });
        }
    }

    /// chip adds a clickable label, a block of style when it has one. It is left out when it
    /// doesn't fit.
    pub fn chip(&mut self, label: &str, style: &str, act: A) {
        let w = self.chip_width(label);
        if self.used + self.used.min(1) + w > self.cols {
            return;
        }
        let pad = " ".repeat(self.pad().max(0) as usize);
        let blank = format!("{style}{}{SGR_RESET}", " ".repeat(w.max(0) as usize));
        self.add(w, &blank, &format!("{style}{pad}{label}{pad}{SGR_RESET}"), &blank, Some(act));
    }

    /// field adds a text field w cells wide.
    pub fn field(&mut self, t: &TextInput, placeholder: &str, focused: bool, w: i64, act: A) {
        if !self.tall {
            self.add(w, "", &render_field(t, placeholder, focused, w, SGR_UNDER), "", Some(act));
            return;
        }
        let [top, mid, bottom] = boxed_field(t, placeholder, focused, w, "");
        self.add(w, &top, &mid, &bottom, Some(act));
    }

    pub fn rows(&self) -> Vec<String> {
        if !self.tall {
            return vec![self.mid.clone()];
        }
        vec![self.top.clone(), self.mid.clone(), self.bottom.clone()]
    }
}

/// AUTO_REATTACH_KEY is the app's setting for relaunching a simulator app without asking
/// (FeatureFlags.simulatorAutoReattachKey).
pub const AUTO_REATTACH_KEY: &str = "simulatorAutoReattachEnabled";

/// WRITE_BOOL_DEFAULT stores one of the app's settings as a boolean. Replaced in tests.
#[allow(clippy::type_complexity)]
pub static WRITE_BOOL_DEFAULT: Seam<dyn Fn(&str, bool) -> Res<()> + Send + Sync> =
    Seam::new(|| Arc::new(write_bool_default_default));

/// write_bool_default stores one of the app's settings as a boolean, through WRITE_BOOL_DEFAULT.
pub fn write_bool_default(key: &str, value: bool) -> Res<()> {
    (WRITE_BOOL_DEFAULT.get())(key, value)
}

/// write_bool_default_default is the live WRITE_BOOL_DEFAULT: `defaults write` with -bool.
fn write_bool_default_default(key: &str, value: bool) -> Res<()> {
    // exec.Command runs LookPath first; a failed start reads "fork/exec <path>: <errno>".
    let bin = crate::support::go_look_path("defaults")?;
    let mut cmd = std::process::Command::new(&bin);
    cmd.args(["write", JACA_DEFAULTS_DOMAIN, key, "-bool", &value.to_string()]);
    // Go's CombinedOutput: the output and the errors, in one buffer, in the order written.
    let (status, combined) = crate::rpc::combined_output(&mut cmd)
        .map_err(|e| format!("fork/exec {}: {}", bin.display(), crate::rpc::go_errno_text(&e)))?;
    if !status.success() {
        let text = first_line(&combined);
        if !text.is_empty() {
            return Err(text.into());
        }
        return Err(exit_status_text(&status).into());
    }
    Ok(())
}

/// banner_notice is the banner's text in w cells: the title in bold yellow, then why.
pub fn banner_notice(title: &str, message: &str, w: i64) -> String {
    let text = clip(&format!("{title}  {message}"), 0.max(w - 2));
    let (mut head, mut rest) = (text.clone(), String::new());
    if text.len() > title.len() {
        // Go slices the bytes; a cut inside a character can't be a Rust string, so it is lossy.
        let bytes = text.as_bytes();
        head = String::from_utf8_lossy(&bytes[..title.len()]).into_owned();
        rest = String::from_utf8_lossy(&bytes[title.len()..]).into_owned();
    }
    pad_styled(&format!("{y}▌{SGR_RESET} {y}{SGR_BOLD}{head}{SGR_RESET}{rest}", y = *SGR_YELLOW), w)
}

/// status_color is NetworkFormatting.statusColor on the theme's colors.
pub fn status_color(t: &NetTransaction) -> String {
    if !t.error.is_empty() {
        return SGR_RED.to_string();
    }
    match t.status_code {
        None => SGR_DIM.to_string(),
        Some(code) if (200..300).contains(&code) => SGR_GREEN.to_string(),
        Some(code) if (300..400).contains(&code) => format!("\x1b[{}m", *COLOR_BLUE),
        Some(code) if (400..500).contains(&code) => SGR_YELLOW.to_string(),
        Some(_) => SGR_RED.to_string(),
    }
}

/// pad_styled fills a styled row out to w cells.
pub fn pad_styled(s: &str, w: i64) -> String {
    format!("{s}{}", " ".repeat(0.max(w - cell_width(&strip_sgr(s))) as usize))
}

/// wrap_cells breaks text into lines of at most w cells, at line breaks first.
pub fn wrap_cells(text: &str, w: i64) -> Vec<String> {
    if w <= 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for para in text.split('\n') {
        let para = sanitize(para.trim_end_matches('\r'));
        if para.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut b = String::new();
        let (mut used, mut prev) = (0, 0);
        for r in para.chars() {
            let rw = width_after(r, prev);
            if used + rw > w {
                out.push(std::mem::take(&mut b));
                used = 0;
            }
            b.push(r);
            used += rw;
            prev = rune_width(r);
        }
        out.push(b);
    }
    out
}

/// TIMELINE_LANES is how many rows the timeline has.
pub const TIMELINE_LANES: i64 = 3;

/// AppPicker is the app's installed-apps list for choosing what to inspect: a search field over
/// the apps, user apps first.
#[derive(Default)]
pub struct AppPicker {
    pub apps: Vec<AppEntry>,
    pub loading: bool,
    pub query: TextInput,
    pub selected: i64,
    /// as last drawn: the screen row of the first app,
    pub top: i64,
    /// and that app's index
    pub start: i64,
}

impl AppPicker {
    /// open shows the list and fetches it again, so a failed listing is retried by reopening.
    /// The listing reaches the picker through its owner: `me` is the owner, `apps` finds the
    /// picker in it (Go's pointer to the picker).
    pub fn open<O: 'static>(
        &mut self,
        p: &Pane,
        device_id: &str,
        me: Weak<RefCell<O>>,
        apps: fn(&mut O) -> &mut AppPicker,
    ) {
        if !self.begin() {
            return;
        }
        let c = p.client();
        let device_id = device_id.to_string();
        p.go(
            move || {
                c.call::<Vec<AppEntry>>("devices.apps", serde_json::json!({ "deviceID": device_id }))
                    .unwrap_or_default()
            },
            move |list| {
                with_mut(&me, |o| apps(o).loaded(list));
            },
        );
    }

    /// begin resets the search for a newly shown list. False when a listing is already in flight,
    /// so the caller starts no other.
    pub fn begin(&mut self) -> bool {
        self.query.set("");
        self.selected = 0;
        if self.loading {
            return false;
        }
        self.loading = true;
        true
    }

    /// loaded takes a listing: user apps first, then by name.
    pub fn loaded(&mut self, mut list: Vec<AppEntry>) {
        self.loading = false;
        if list.is_empty() {
            return; // keep the last list when a refresh comes back empty
        }
        list.sort_by(|a, b| {
            b.is_user_app
                .cmp(&a.is_user_app)
                .then_with(|| cw_go_lower(&a.display()).cmp(&cw_go_lower(&b.display())))
        });
        self.apps = list;
    }

    pub fn filtered(&self) -> Vec<AppEntry> {
        let q = cw_go_lower(&self.query.string());
        if q.is_empty() {
            return self.apps.clone();
        }
        self.apps
            .iter()
            .filter(|app| cw_go_lower(&app.id).contains(&q) || cw_go_lower(&app.display()).contains(&q))
            .cloned()
            .collect()
    }

    /// key returns the chosen app's id, or done when the list was dismissed: (pkg, done).
    pub fn key(&mut self, k: &[u8]) -> (String, bool) {
        let apps = self.filtered();
        if is_esc(k) {
            return (String::new(), true);
        } else if is_arrow_up(k) {
            self.selected = clamp_index(self.selected - 1, apps.len() as i64);
        } else if is_arrow_down(k) {
            self.selected = clamp_index(self.selected + 1, apps.len() as i64);
        } else if is_enter(k) {
            if self.selected >= 0
                && let Some(app) = apps.get(self.selected as usize)
            {
                return (app.id.clone(), true);
            }
        } else if self.query.handle(k) {
            self.selected = 0;
        }
        (String::new(), false)
    }

    pub fn mouse(&mut self, m: MouseEvent) -> (String, bool) {
        let apps = self.filtered();
        if m.button == 64 {
            self.selected = clamp_index(self.selected - 1, apps.len() as i64);
        } else if m.button == 65 {
            self.selected = clamp_index(self.selected + 1, apps.len() as i64);
        } else if m.button == 0 && m.y >= self.top && self.start + m.y - self.top < apps.len() as i64 {
            let at = self.start + m.y - self.top;
            if at >= 0
                && let Some(app) = apps.get(at as usize)
            {
                return (app.id.clone(), true);
            }
        }
        (String::new(), false)
    }

    pub fn frame(&mut self, rows: i64, cols: i64) -> Vec<String> {
        let mut frame = Vec::new();
        let mut head = 2;
        if toolbar_rows(rows) == 3 && cols >= 12 {
            let [top, mid, bottom] = boxed_field(&self.query, "Search apps…", true, cols, "");
            frame.extend([top, mid, bottom]);
            head = 4;
        } else {
            frame.push(render_field(&self.query, "Search apps…", true, cols.min(40), SGR_UNDER));
        }
        frame.push(String::new());
        self.top = head + 1;
        let apps = self.filtered();
        if self.loading && self.apps.is_empty() {
            frame.push(format!("{SGR_DIM}…{SGR_RESET}"));
            return frame;
        }
        self.selected = clamp_index(self.selected, apps.len() as i64);
        let room = 1.max(rows - head - 1);
        self.start = list_window(self.selected, room);
        let mut i = self.start;
        while i < apps.len() as i64 && i < self.start + room {
            let Some(app) = apps.get(i as usize) else { break };
            let mut dot = "  ".to_string();
            if app.is_user_app {
                dot = format!("{}•{SGR_RESET} ", *SGR_GREEN);
            }
            let title = clip(&sanitize(&app.display()), 0.max(cols - 4));
            let mut subtitle = String::new();
            let rest = cols - 4 - cell_width(&title) - 2;
            if app.name.is_some() && rest > 0 {
                subtitle = format!("  {SGR_DIM}{}{SGR_RESET}", clip(&sanitize(&app.id), rest));
            }
            frame.push(list_row(&format!("{dot}{title}{subtitle}"), i == self.selected, cols));
            i += 1;
        }
        frame
    }
}

#[cfg(test)]
mod parity_tests {
    use super::*;

    // encoding/json leaves a null element of a []byte array at 0 (go1.27.1: "h\x00i").
    #[test]
    fn null_byte_element_decodes_as_zero() {
        let got: NetBodies =
            crate::support::unmarshal(r#"{"request":null,"response":[104,null,105]}"#).unwrap();
        assert_eq!(got.response, b"h\0i");
        assert!(got.request.is_empty());
    }

    // os.Getenv keeps invalid UTF-8; json.Unmarshal still reads the id, so Go opens the viewer.
    #[test]
    fn env_device_keeps_invalid_utf8() {
        use std::os::unix::ffi::OsStrExt;
        let old = std::env::var_os(DEVICE_ENV);
        // SAFETY: tests run one at a time (RUST_TEST_THREADS=1).
        unsafe {
            std::env::set_var(DEVICE_ENV, std::ffi::OsStr::from_bytes(b"{\"id\":\"X\",\"model\":\"\xff\"}"))
        };
        let got = env_device();
        // SAFETY: as above.
        unsafe {
            match old {
                Some(v) => std::env::set_var(DEVICE_ENV, v),
                None => std::env::remove_var(DEVICE_ENV),
            }
        }
        let d = got.unwrap();
        assert_eq!(d.id, "X");
        assert_eq!(d.model, "\u{FFFD}");
    }

    // exec.Command runs LookPath first (go1.27.1 with PATH=/nonexistent).
    #[test]
    fn write_bool_default_reads_look_path_error() {
        let _path = crate::support::EnvGuard::set("PATH", "/nonexistent");
        let err = write_bool_default_default(AUTO_REATTACH_KEY, true).unwrap_err();
        assert_eq!(err.to_string(), r#"exec: "defaults": executable file not found in $PATH"#);
    }
}
