//! The newline-delimited JSON-RPC connection to jacad's Unix socket.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, SystemTime};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded, select};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::*;

/// PROTOCOL_VERSION must match DaemonProtocol.version in Sources/Core/Daemon/DaemonProtocol.swift.
pub const PROTOCOL_VERSION: i64 = 1;

/// RpcError is a JSON-RPC error object from jacad.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RpcError {
    #[serde(rename = "code")]
    pub code: i64,
    #[serde(rename = "message")]
    pub message: String,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RpcError {}

/// One line from jacad: a reply (id set) or an event notification (method "event").
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Inbound {
    id: Option<i64>,
    method: String,
    // Some("null") for an explicit null; None only when the key is missing (Go's nil RawMessage).
    #[serde(deserialize_with = "some_raw")]
    result: Option<Box<RawValue>>,
    error: Option<RpcError>,
    params: Option<InboundParams>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct InboundParams {
    topic: String,
    // As for Inbound.result: None only when the key is missing.
    #[serde(deserialize_with = "some_raw")]
    data: Option<Box<RawValue>>,
}

/// some_raw reads a present value, null included, as Some, so only a missing key is None.
fn some_raw<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Box<RawValue>>, D::Error> {
    Box::<RawValue>::deserialize(d).map(Some)
}

/// Event is one message on a subscribed topic.
#[derive(Debug, Clone)]
pub struct Event {
    pub topic: String,
    // None when jacad sent no data key (Go's nil RawMessage); read it through data().
    data: Option<Box<RawValue>>,
}

impl Event {
    /// An event with data given as JSON text. Text that is not JSON becomes null.
    pub fn new(topic: &str, data: &str) -> Event {
        Event { topic: topic.to_string(), data: Some(raw_json(data)) }
    }

    /// data is the event's JSON text, "" when jacad sent no data key (Go's nil ev.Data).
    pub fn data(&self) -> &str {
        self.data.as_deref().map_or("", RawValue::get)
    }

    /// Decodes the data into a T the way json.Unmarshal(ev.Data, &t) does. A missing data key
    /// fails, as json.Unmarshal(nil) does.
    pub fn decode<T: DeserializeOwned + Default>(&self) -> Res<T> {
        match &self.data {
            Some(raw) => unmarshal(raw.get()),
            None => Err(Box::new(MissingJson)),
        }
    }
}

/// MissingJson is json.Unmarshal's error for no input: a reply without a result, or an event
/// without data.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MissingJson;

impl std::fmt::Display for MissingJson {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("unexpected end of JSON input")
    }
}

impl std::error::Error for MissingJson {}

/// decode_result reads a call's result into a T as Go's `json.Unmarshal(msg.Result, out)` does.
/// A missing result fails with MissingJson, except for Ignore, which stands for Go's nil `out`
/// that is never decoded. Err(MissingJson) from the call itself is treated the same way.
pub fn decode_result<T: DeserializeOwned + Default>(result: Res<Option<Box<RawValue>>>) -> Res<T> {
    // type_name and not TypeId: TypeId needs T: 'static, which generic callers don't state.
    let ignored = std::any::type_name::<T>() == std::any::type_name::<Ignore>();
    match result {
        Ok(Some(raw)) => unmarshal(raw.get()),
        Ok(None) => Ok(T::default()),
        Err(e) if ignored && e.is::<MissingJson>() => Ok(T::default()),
        Err(e) => Err(e),
    }
}

/// raw_json is text as a RawValue: null when it is not JSON.
pub fn raw_json(text: &str) -> Box<RawValue> {
    RawValue::from_string(text.to_string()).unwrap_or_else(|_| null_raw())
}

fn null_raw() -> Box<RawValue> {
    RawValue::from_string("null".to_string()).unwrap_or_else(|_| unreachable_raw())
}

// "null" is always valid JSON; this only satisfies the type without a panic path.
fn unreachable_raw() -> Box<RawValue> {
    serde_json::value::to_raw_value(&()).unwrap_or_default()
}

/// EVENT_QUEUE_CAP bounds the client-side event queue. Past it, events are skipped and the pane is
/// told with a synthetic events.dropped, the way jacad reports a slow connection.
pub const EVENT_QUEUE_CAP: usize = 4096;

/// CALL_TIMEOUT is how long call waits for a reply.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// DroppedNote is the events.dropped payload (DroppedEvents in DaemonEventBus.swift).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DroppedNote {
    #[serde(rename = "topic")]
    pub topic: String,
    #[serde(rename = "count")]
    pub count: i64,
}

struct CallState {
    next_id: i64,
    pending: HashMap<i64, Sender<Inbound>>,
    closed: bool, // set once the read loop ends; a call after that fails at once
}

struct EventQueue {
    queue: std::collections::VecDeque<Event>,
    dropped: Vec<(String, i64)>, // events skipped since the queue was last full, by topic
    closed: bool,
}

/// Client is a newline-delimited JSON-RPC connection to jacad's Unix socket. It is shared
/// between threads (`Arc<Client>`): calls may be made from any thread.
pub struct Client {
    writer: Mutex<Option<UnixStream>>,
    state: Mutex<CallState>,
    // Events are queued here and pumped into `events`, so the read loop never blocks on a busy
    // UI (a blocked read loop would also stall the replies a pane's own call waits for).
    queue: Mutex<EventQueue>,
    qcond: Condvar,
    /// Events, in order, one at a time (an unbuffered channel, as in Go).
    pub events: Receiver<Event>,
    /// Disconnected (recv returns Err at once) when the connection has ended.
    pub closed: Receiver<()>,
    // Kept so `events` never reports a disconnect: it only ever blocks, like a Go channel nobody
    // closes.
    _events_tx: Sender<Event>,
    closed_tx: Mutex<Option<Sender<()>>>,
}

pub fn daemon_dir() -> PathBuf {
    // var_os: Go's os.Getenv keeps bytes that are not UTF-8.
    if let Some(d) = std::env::var_os("JACA_DAEMON_DIR")
        && !d.is_empty()
    {
        return PathBuf::from(d);
    }
    // filepath.Join cleans the path.
    os_path(join_clean_bytes(&[home_dir().as_os_str().as_encoded_bytes(), b".jaca"]))
}

/// home_dir is $HOME, as os.UserHomeDir reads it on macOS ("" when unset).
pub fn home_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

pub fn socket_path() -> PathBuf {
    socket_path_in(&daemon_dir())
}

/// socket_path_in is filepath.Join(dir, "jacad.sock"): cleaned as text, so a ".." or a doubled
/// slash in $JACA_DAEMON_DIR or $HOME is resolved before the dial, as in Go.
fn socket_path_in(dir: &Path) -> PathBuf {
    os_path(join_clean_bytes(&[dir.as_os_str().as_encoded_bytes(), b"jacad.sock"]))
}

/// jacad_path finds the jacad binary: $JACAD_PATH, then the installed Jaca.app, then the newest
/// build Xcode left in DerivedData (what scripts/run.sh launches), so a checkout that was only
/// ever run from source still has a daemon to start.
pub fn jacad_path() -> Res<PathBuf> {
    let mut candidates: Vec<PathBuf> = vec![
        PathBuf::from(std::env::var_os("JACAD_PATH").unwrap_or_default()),
        PathBuf::from("/Applications/Jaca.app/Contents/MacOS/jacad"),
    ];
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        candidates.push(os_path(join_clean_bytes(&[
            home.as_encoded_bytes(),
            b"Applications/Jaca.app/Contents/MacOS/jacad",
        ])));
        // filepath.Glob over the joined path: glob characters in $HOME count as pattern too.
        let pattern = join_clean_bytes(&[
            home.as_encoded_bytes(),
            b"Library/Developer/Xcode/DerivedData/Jaca-*/Build/Products/*/Jaca.app/Contents/MacOS/jacad",
        ]);
        let mut built: Vec<PathBuf> = go_glob(&pattern).into_iter().map(os_path).collect();
        built.sort_by_key(|a| std::cmp::Reverse(mod_time(a)));
        candidates.extend(built);
    }
    for c in candidates {
        if c.as_os_str().is_empty() {
            continue;
        }
        if let Ok(st) = std::fs::metadata(&c)
            && !st.is_dir()
        {
            return Ok(c);
        }
    }
    Err("jacad not found: install Jaca.app in /Applications or set JACAD_PATH".into())
}

/// mod_time is a file's modification time, the Unix epoch when it can't be read.
pub fn mod_time(path: &Path) -> SystemTime {
    std::fs::metadata(path).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH)
}

/// ensure_daemon starts jacad if its socket isn't answering. `jacad call ping` spawns it.
pub fn ensure_daemon() -> Res<()> {
    if let Ok(c) = UnixStream::connect(socket_path()) {
        let _ = c.shutdown(Shutdown::Both);
        return Ok(());
    }
    let mut bin = jacad_path()?;
    // exec.Command looks a bare name up in $PATH and fails before starting anything.
    if !bin.as_os_str().as_encoded_bytes().contains(&b'/') {
        bin = go_look_path(&bin.to_string_lossy()).map_err(|e| format!("{e}: "))?;
    }
    let mut cmd = Command::new(&bin);
    cmd.args(["call", "ping"]);
    let (status, out) = combined_output(&mut cmd).map_err(|e| start_error_text(&bin, &e))?;
    if !status.success() {
        let mut raw = exit_status_text(&status).into_bytes();
        raw.extend_from_slice(b": ");
        raw.extend_from_slice(go_trim_space_bytes(&out));
        return Err(Box::new(RawTextError(raw)));
    }
    Ok(())
}

/// RawTextError is a Go error whose text holds bytes that need not be UTF-8, as in
/// fmt.Errorf("%s: %s", err, out). Display reads it the way Go's rune walk does (one U+FFFD per
/// bad byte); a writer to stderr takes the bytes from raw().
#[derive(Debug)]
pub struct RawTextError(pub Vec<u8>);

impl RawTextError {
    /// raw is the error text as Go holds it.
    pub fn raw(&self) -> &[u8] {
        &self.0
    }
}

impl std::fmt::Display for RawTextError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&go_utf8_lossy(&self.0))
    }
}

impl std::error::Error for RawTextError {}

/// go_trim_space_bytes is strings.TrimSpace over bytes: Unicode white space is removed at both
/// ends, and a byte that is not valid UTF-8 stops the trim.
pub fn go_trim_space_bytes(data: &[u8]) -> &[u8] {
    fn first_space_len(b: &[u8]) -> Option<usize> {
        let n = match b.first()? {
            0x00..=0x7f => 1,
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            _ => 4,
        };
        let c = std::str::from_utf8(b.get(..n)?).ok()?.chars().next()?;
        c.is_whitespace().then_some(n)
    }
    fn last_space_len(b: &[u8]) -> Option<usize> {
        (1..=4.min(b.len())).find_map(|n| {
            let s = std::str::from_utf8(&b[b.len() - n..]).ok()?;
            let c = s.chars().next()?;
            (s.chars().count() == 1 && c.is_whitespace()).then_some(n)
        })
    }
    let mut s = data;
    while let Some(n) = first_space_len(s) {
        s = &s[n..];
    }
    while let Some(n) = last_space_len(s) {
        s = &s[..s.len() - n];
    }
    s
}

/// combined_output is Go's CombinedOutput: stdin from /dev/null, and stdout and stderr on one
/// pipe, so the output keeps the order the child wrote it in. Err is a start failure.
pub fn combined_output(cmd: &mut Command) -> std::io::Result<(std::process::ExitStatus, Vec<u8>)> {
    use std::io::Read;
    let (mut reader, writer) = std::io::pipe()?;
    cmd.stdin(std::process::Stdio::null()).stdout(writer.try_clone()?).stderr(writer);
    let spawned = cmd.spawn();
    // The command holds the pipe's write ends: drop them, or the read never sees the end.
    cmd.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    let mut child = spawned?;
    let mut out = Vec::new();
    let _ = reader.read_to_end(&mut out);
    Ok((child.wait()?, out))
}

/// start_error_text is the text of Go's error when exec can't start bin, followed by the empty
/// output as ensureDaemon formats it: "fork/exec <bin>: permission denied: ".
fn start_error_text(bin: &Path, e: &std::io::Error) -> String {
    format!("fork/exec {}: {}: ", bin.display(), go_errno_text(e))
}

/// go_errno_text is an OS error as Go's syscall.Errno reads it: the strerror text without
/// " (os error N)", first letter lowercase ("permission denied"). Other errors keep their text.
pub fn go_errno_text(e: &std::io::Error) -> String {
    let text = e.to_string();
    let Some(code) = e.raw_os_error() else { return text };
    let text = text.strip_suffix(&format!(" (os error {code})")).unwrap_or(&text);
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => format!("errno {code}"),
    }
}

/// exit_status_text is how Go's exec.ExitError reads: "exit status 1", "signal: killed", or
/// "signal: segmentation fault (core dumped)".
pub fn exit_status_text(status: &std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    if let Some(code) = status.code() {
        return format!("exit status {code}");
    }
    if let Some(sig) = status.signal() {
        let core = if status.core_dumped() { " (core dumped)" } else { "" };
        return format!("signal: {}{core}", signal_name(sig));
    }
    "exit status unknown".to_string()
}

/// SIGNAL_NAMES is Go's darwin signal table (syscall zerrors_darwin_arm64.go), for 1 to 31.
const SIGNAL_NAMES: [&str; 31] = [
    "hangup",
    "interrupt",
    "quit",
    "illegal instruction",
    "trace/BPT trap",
    "abort trap",
    "EMT trap",
    "floating point exception",
    "killed",
    "bus error",
    "segmentation fault",
    "bad system call",
    "broken pipe",
    "alarm clock",
    "terminated",
    "urgent I/O condition",
    "suspended (signal)",
    "suspended",
    "continued",
    "child exited",
    "stopped (tty input)",
    "stopped (tty output)",
    "I/O possible",
    "cputime limit exceeded",
    "filesize limit exceeded",
    "virtual timer expired",
    "profiling timer expired",
    "window size changes",
    "information request",
    "user defined signal 1",
    "user defined signal 2",
];

/// signal_name is syscall.Signal.String(): the table name, or "signal N" outside it.
fn signal_name(sig: i32) -> String {
    match usize::try_from(sig).ok().and_then(|n| n.checked_sub(1)).and_then(|i| SIGNAL_NAMES.get(i)) {
        Some(name) => (*name).to_string(),
        None => format!("signal {sig}"),
    }
}

/// dial_error_text is Go's *net.OpError text for a failed connect to path. std refuses a path
/// too long for sockaddr_un before the syscall, with its own text; Go's connect fails there with
/// EINVAL.
fn dial_error_text(path: &Path, e: &std::io::Error) -> String {
    let reason = if e.kind() == std::io::ErrorKind::InvalidInput && e.raw_os_error().is_none() {
        "invalid argument".to_string()
    } else {
        go_errno_text(e)
    };
    format!("dial unix {}: connect: {reason}", path.display())
}

/// dial connects (starting jacad if needed) and performs the hello handshake.
pub fn dial() -> Res<Arc<Client>> {
    ensure_daemon()?;
    let path = socket_path();
    let conn = UnixStream::connect(&path).map_err(|e| dial_error_text(&path, &e))?;
    let c = Client::from_stream(conn)?;
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Hello {
        #[serde(rename = "protocolVersion")]
        _protocol_version: i64,
    }
    if let Err(e) = c.call::<Hello>(
        "hello",
        serde_json::json!({"protocolVersion": PROTOCOL_VERSION, "client": "jaca-herdr"}),
    ) {
        c.close();
        return Err(e);
    }
    Ok(c)
}

impl Client {
    /// from_stream runs a client over a connected stream (jacad's socket, or one end of a pair
    /// in tests). It does not say hello.
    pub fn from_stream(conn: UnixStream) -> Res<Arc<Client>> {
        let reader = conn.try_clone()?;
        let c = Client::make(Some(conn));
        let rc = Arc::clone(&c);
        thread::spawn(move || rc.read_loop(reader));
        let pc = Arc::clone(&c);
        thread::spawn(move || pc.pump());
        Ok(c)
    }

    /// closed_client is a client with no connection: every call fails with "jacad closed the
    /// connection" and `closed` is already disconnected. Panes in tests use it.
    pub fn closed_client() -> Arc<Client> {
        let c = Client::make(None);
        c.finish();
        c
    }

    fn make(conn: Option<UnixStream>) -> Arc<Client> {
        let (events_tx, events) = bounded(0);
        let (closed_tx, closed) = bounded(0);
        Arc::new(Client {
            writer: Mutex::new(conn),
            state: Mutex::new(CallState { next_id: 0, pending: HashMap::new(), closed: false }),
            queue: Mutex::new(EventQueue {
                queue: std::collections::VecDeque::new(),
                dropped: Vec::new(),
                closed: false,
            }),
            qcond: Condvar::new(),
            events,
            closed,
            _events_tx: events_tx,
            closed_tx: Mutex::new(Some(closed_tx)),
        })
    }

    fn read_loop(&self, stream: UnixStream) {
        let mut r = BufReader::with_capacity(1 << 20, stream);
        let mut line = Vec::new();
        loop {
            reset_line(&mut line);
            match r.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            if line.last() != Some(&b'\n') {
                break; // the connection ended mid-line, as bufio.ReadBytes reports it
            }
            // json.Unmarshal: a null leaves a field empty, keys match ignoring case, and a byte
            // that is not UTF-8 reads as U+FFFD.
            let Ok(msg) = unmarshal_bytes::<Inbound>(&line) else { continue };
            if msg.method == "event"
                && let Some(params) = msg.params
            {
                self.inject(Event { topic: params.topic, data: params.data });
                continue;
            }
            let Some(id) = msg.id else { continue };
            let ch = lock(&self.state).pending.remove(&id);
            if let Some(ch) = ch {
                let _ = ch.send(msg);
            }
        }
        self.finish();
    }

    /// finish marks the connection ended: pending calls fail, `closed` disconnects and the pump
    /// stops.
    fn finish(&self) {
        {
            let mut st = lock(&self.state);
            st.closed = true;
            st.pending.clear(); // dropping each sender fails its waiting call
        }
        lock(&self.closed_tx).take();
        lock(&self.queue).closed = true;
        self.qcond.notify_all();
    }

    /// inject queues an event for the pane. When the queue is full the event is skipped and
    /// counted; an events.dropped note for its topic is queued as soon as there is room again,
    /// ahead of any later event.
    fn inject(&self, ev: Event) {
        let mut q = lock(&self.queue);
        if q.queue.len() >= EVENT_QUEUE_CAP {
            match q.dropped.iter_mut().find(|(t, _)| *t == ev.topic) {
                Some((_, n)) => *n += 1,
                None => q.dropped.push((ev.topic, 1)),
            }
            return;
        }
        flush_dropped(&mut q);
        q.queue.push_back(ev);
        self.qcond.notify_one();
    }

    /// pump hands queued events to `events` in order until the connection closes.
    fn pump(&self) {
        loop {
            let ev = {
                let mut q = lock(&self.queue);
                loop {
                    if !q.queue.is_empty() {
                        break;
                    }
                    if q.closed {
                        return;
                    }
                    q = self.qcond.wait(q).unwrap_or_else(|e| e.into_inner());
                }
                let Some(ev) = q.queue.pop_front() else { continue };
                flush_dropped(&mut q);
                ev
            };
            select! {
                send(self._events_tx, ev) -> _ => {}
                recv(self.closed) -> _ => return,
            }
        }
    }

    /// call sends a request and decodes its result into a T, waiting up to CALL_TIMEOUT for the
    /// reply. `params` of `()` sends no params. A null result is T's default, as in Go; a reply
    /// with no result fails with MissingJson unless T is Ignore.
    pub fn call<T: DeserializeOwned + Default>(&self, method: &str, params: impl Serialize) -> Res<T> {
        self.call_timeout(method, params, CALL_TIMEOUT)
    }

    /// call_timeout is call with its own wait, for methods that legitimately run long.
    pub fn call_timeout<T: DeserializeOwned + Default>(
        &self,
        method: &str,
        params: impl Serialize,
        timeout: Duration,
    ) -> Res<T> {
        decode_result(self.call_raw(method, params, timeout))
    }

    /// call_raw is call_timeout returning the result as jacad sent it. A reply with no result key
    /// fails with MissingJson.
    pub fn call_raw(
        &self,
        method: &str,
        params: impl Serialize,
        timeout: Duration,
    ) -> Res<Option<Box<RawValue>>> {
        let params = params_json(&params)?;
        self.call_bytes(method, params.map(String::into_bytes), timeout)
    }

    /// call_json_bytes is call for params already encoded as JSON bytes, which go to jacad as
    /// they are, invalid UTF-8 included, as json.Marshal sends a json.RawMessage. Only the HTML
    /// characters are escaped, as for every request.
    pub fn call_json_bytes<T: DeserializeOwned + Default>(&self, method: &str, params: Vec<u8>) -> Res<T> {
        decode_result(self.call_bytes(method, Some(params), CALL_TIMEOUT))
    }

    /// call_bytes sends one request with params as JSON bytes (None for no params) and waits for
    /// the reply.
    fn call_bytes(
        &self,
        method: &str,
        params: Option<Vec<u8>>,
        timeout: Duration,
    ) -> Res<Option<Box<RawValue>>> {
        let (id, rx) = {
            let mut st = lock(&self.state);
            if st.closed {
                return Err("jacad closed the connection".into());
            }
            st.next_id += 1;
            let id = st.next_id;
            let (tx, rx) = bounded(1);
            st.pending.insert(id, tx);
            (id, rx)
        };
        let forget = || {
            lock(&self.state).pending.remove(&id);
        };
        // json.Marshal of Go's request map: the keys sorted, "params" left out for no params.
        let mut line = match serde_json::to_string(method) {
            Ok(method) => format!(r#"{{"id":{id},"jsonrpc":"2.0","method":{method}"#).into_bytes(),
            Err(e) => {
                forget();
                return Err(e.into());
            }
        };
        if let Some(params) = params {
            line.extend_from_slice(br#","params":"#);
            line.extend(params);
        }
        line.push(b'}');
        let mut line = escape_html_bytes(&line);
        line.push(b'\n');
        let written = match lock(&self.writer).as_mut() {
            Some(w) => w.write_all(&line).map_err(AnyError::from),
            None => Err("jacad closed the connection".into()),
        };
        if let Err(e) = written {
            forget();
            return Err(e);
        }
        let msg = match rx.recv_timeout(timeout) {
            Ok(m) => m,
            Err(RecvTimeoutError::Disconnected) => return Err("jacad closed the connection".into()),
            Err(RecvTimeoutError::Timeout) => {
                forget();
                return Err(format!("{method}: no reply from jacad after {}", go_duration(timeout)).into());
            }
        };
        if let Some(e) = msg.error {
            return Err(Box::new(e));
        }
        match msg.result {
            Some(raw) => Ok(Some(raw)),
            None => Err(Box::new(MissingJson)),
        }
    }

    pub fn subscribe(&self, topics: &[&str]) -> Res<()> {
        self.call::<Ignore>("events.subscribe", serde_json::json!({ "topics": topics }))?;
        Ok(())
    }

    /// close ends the connection; the read loop then fails every pending call.
    pub fn close(&self) {
        if let Some(w) = lock(&self.writer).as_ref() {
            let _ = w.shutdown(Shutdown::Both);
        }
    }
}

/// params_json is the JSON text of a call's params, None when they encode as null. Maps come out
/// with their keys sorted, as json.Marshal writes them. A raw value that serde_json can't read
/// back as a Value (an unpaired surrogate escape, a number past f64's range) goes as it was
/// written, compacted, as json.Marshal sends a json.RawMessage.
fn params_json(params: &impl Serialize) -> Res<Option<String>> {
    let text = match serde_json::to_value(params) {
        Ok(serde_json::Value::Null) => return Ok(None),
        Ok(value) => serde_json::to_string(&value)?,
        Err(_) => json_compact(&serde_json::to_string(params)?),
    };
    Ok((text != "null").then_some(text))
}

/// json_compact is json.Compact for valid JSON text: the space between tokens is dropped.
fn json_compact(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    let (mut in_string, mut escaped) = (false, false);
    for c in json.chars() {
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
        } else if !matches!(c, ' ' | '\t' | '\n' | '\r') {
            in_string = c == '"';
            out.push(c);
        }
    }
    out
}

/// escape_html_bytes is escape_html on JSON bytes: <, >, & and U+2028/U+2029 become \u escapes,
/// and every other byte, an invalid one included, stays as it is.
pub fn escape_html_bytes(json: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(json.len() + 16);
    let mut i = 0;
    while i < json.len() {
        match json[i] {
            b'<' => out.extend_from_slice(br"\u003c"),
            b'>' => out.extend_from_slice(br"\u003e"),
            b'&' => out.extend_from_slice(br"\u0026"),
            0xE2 if json.get(i + 1) == Some(&0x80) && matches!(json.get(i + 2), Some(0xA8 | 0xA9)) => {
                out.extend_from_slice(if json[i + 2] == 0xA8 { br"\u2028" } else { br"\u2029" });
                i += 2;
            }
            b => out.push(b),
        }
        i += 1;
    }
    out
}

/// json_compact_bytes is json.Compact for valid JSON bytes: the space between tokens is dropped,
/// and the bytes inside strings, invalid UTF-8 included, stay as they are.
pub fn json_compact_bytes(json: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(json.len());
    let (mut in_string, mut escaped) = (false, false);
    for &b in json {
        if in_string {
            out.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
        } else if !matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
            in_string = b == b'"';
            out.push(b);
        }
    }
    out
}

/// flush_dropped queues the pending events.dropped notes. Called with the queue locked.
fn flush_dropped(q: &mut EventQueue) {
    for (topic, count) in std::mem::take(&mut q.dropped) {
        let note = marshal(&DroppedNote { topic, count }).unwrap_or_else(|_| "null".into());
        q.queue.push_back(Event::new("events.dropped", &note));
    }
}

/// READ_LINE_KEEP is the most line-buffer capacity the reader keeps between messages: the size of
/// its BufReader, as Go keeps only its bufio buffer.
const READ_LINE_KEEP: usize = 1 << 20;

/// reset_line empties the reader's line buffer for the next message. A buffer that grew past
/// READ_LINE_KEEP for one large reply is freed, as Go's ReadBytes leaves each line to the GC.
fn reset_line(line: &mut Vec<u8>) {
    if line.capacity() > READ_LINE_KEEP {
        *line = Vec::new();
    } else {
        line.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    // A large reply must not leave the reader holding its size for the rest of the connection.
    #[test]
    fn reset_line_frees_a_buffer_past_the_reader_size() {
        let mut line = Vec::with_capacity(64 << 20);
        line.extend_from_slice(b"{}\n");
        reset_line(&mut line);
        assert!(line.is_empty());
        assert!(line.capacity() <= READ_LINE_KEEP, "kept {} bytes", line.capacity());

        let mut small = Vec::with_capacity(4096);
        small.extend_from_slice(b"{}\n");
        reset_line(&mut small);
        assert!(small.is_empty());
        assert_eq!(small.capacity(), 4096);
    }

    fn run_sh(script: &str) -> (std::process::ExitStatus, Vec<u8>) {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script]);
        combined_output(&mut cmd).unwrap()
    }

    #[test]
    fn exit_status_text_names_signals_as_go() {
        for (sig, want) in [
            ("SEGV", "signal: segmentation fault"),
            ("BUS", "signal: bus error"),
            ("ILL", "signal: illegal instruction"),
            ("TRAP", "signal: trace/BPT trap"),
            ("FPE", "signal: floating point exception"),
            ("ALRM", "signal: alarm clock"),
            ("USR1", "signal: user defined signal 1"),
            ("KILL", "signal: killed"),
            ("TERM", "signal: terminated"),
        ] {
            let (status, out) = run_sh(&format!("ulimit -c 0; echo out; kill -{sig} $$"));
            assert_eq!(exit_status_text(&status), want, "{sig}");
            assert_eq!(out, b"out\n");
        }
        assert_eq!(signal_name(64), "signal 64");
        assert_eq!(signal_name(31), "user defined signal 2");
    }

    #[test]
    fn combined_output_keeps_write_order() {
        let (status, out) = run_sh("echo a; echo b >&2; echo c; exit 3");
        assert_eq!(exit_status_text(&status), "exit status 3");
        assert_eq!(String::from_utf8_lossy(&out), "a\nb\nc\n");
    }

    #[test]
    fn start_error_reads_as_go() {
        let dir = std::env::temp_dir().join(format!("jaca-noexec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("jacad");
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o644)).unwrap();
        let e = combined_output(Command::new(&bin).args(["call", "ping"])).unwrap_err();
        assert_eq!(start_error_text(&bin, &e), format!("fork/exec {}: permission denied: ", bin.display()));
        let missing = dir.join("missing");
        let e = combined_output(&mut Command::new(&missing)).unwrap_err();
        assert_eq!(go_errno_text(&e), "no such file or directory");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn pair() -> (Arc<Client>, UnixStream) {
        let (a, b) = UnixStream::pair().unwrap();
        (Client::from_stream(a).unwrap(), b)
    }

    #[derive(Debug, Default, PartialEq, Deserialize)]
    #[serde(default)]
    struct Info {
        id: String,
    }

    #[test]
    fn event_without_data_fails_to_decode() {
        let (c, mut d) = pair();
        d.write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"event\",\"params\":{\"topic\":\"net.state.x\"}}\n")
            .unwrap();
        d.write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"event\",\"params\":{\"topic\":\"net.state.y\",\"data\":null}}\n")
            .unwrap();
        let ev = c.events.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!((ev.topic.as_str(), ev.data()), ("net.state.x", ""));
        let err = ev.decode::<Info>().unwrap_err();
        assert_eq!(err.to_string(), "unexpected end of JSON input");
        let ev = c.events.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!((ev.topic.as_str(), ev.data()), ("net.state.y", "null"));
        assert_eq!(ev.decode::<Info>().unwrap(), Info::default());
    }

    #[test]
    fn reply_without_result_fails_unless_ignored() {
        let (c, d) = pair();
        let mut r = BufReader::new(d.try_clone().unwrap());
        let mut w = d;
        thread::spawn(move || {
            let mut line = String::new();
            while r.read_line(&mut line).unwrap_or(0) > 0 {
                let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                let id = req["id"].as_i64().unwrap();
                let reply = if req["method"] == "null" {
                    format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":null}}\n")
                } else {
                    format!("{{\"jsonrpc\":\"2.0\",\"id\":{id}}}\n")
                };
                w.write_all(reply.as_bytes()).unwrap();
                line.clear();
            }
        });
        let err = c.call::<Info>("logs.open", ()).unwrap_err();
        assert_eq!(err.to_string(), "unexpected end of JSON input");
        let err = c.call::<bool>("gradle.kill", ()).unwrap_err();
        assert_eq!(err.to_string(), "unexpected end of JSON input");
        assert!(c.call::<Ignore>("network.clear", ()).is_ok());
        assert_eq!(c.call::<Info>("null", ()).unwrap(), Info::default());
        let raw = c.call::<Option<Box<RawValue>>>("null", ()).unwrap();
        assert!(raw.is_none());
        let call: crate::CallFn = {
            let c = Arc::clone(&c);
            Arc::new(move |m, p, t| c.call_raw(m, p, t))
        };
        let err = crate::call_with::<Info>(&call, "logs.open", (), CALL_TIMEOUT).unwrap_err();
        assert_eq!(err.to_string(), "unexpected end of JSON input");
        assert!(crate::call_with::<Ignore>(&call, "network.clear", (), CALL_TIMEOUT).is_ok());
    }

    // json.Unmarshal into Go's inbound: a null message leaves "", a null topic leaves "", keys
    // match ignoring case, and a stray non-UTF-8 byte reads as U+FFFD.
    #[test]
    fn inbound_lines_decode_as_json_unmarshal_does() {
        let (c, d) = pair();
        let mut r = BufReader::new(d.try_clone().unwrap());
        let mut w = d;
        thread::spawn(move || {
            let mut line = String::new();
            while r.read_line(&mut line).unwrap_or(0) > 0 {
                let req: serde_json::Value = serde_json::from_str(&line).unwrap();
                let id = req["id"].as_i64().unwrap();
                let reply: Vec<u8> = match req["method"].as_str().unwrap() {
                    "null.message" => format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"error\":{{\"code\":-1,\"message\":null}}}}\n"
                    )
                    .into(),
                    "upper" => format!("{{\"ID\":{id},\"Result\":{{\"id\":\"x\"}}}}\n").into(),
                    _ => [format!("{{\"id\":{id},\"result\":{{\"id\":\"a").as_bytes(), b"\xff", b"\"}}\n"]
                        .concat(),
                };
                w.write_all(&reply).unwrap();
                if id == 1 {
                    w.write_all(b"{\"method\":\"event\",\"params\":{\"topic\":null,\"data\":1}}\n").unwrap();
                }
                line.clear();
            }
        });
        let err = c.call_raw("null.message", (), Duration::from_secs(5)).unwrap_err();
        let err = err.downcast::<RpcError>().unwrap();
        assert_eq!(*err, RpcError { code: -1, message: String::new() });
        let ev = c.events.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!((ev.topic.as_str(), ev.data()), ("", "1"));
        assert_eq!(c.call::<Info>("upper", ()).unwrap(), Info { id: "x".into() });
        assert_eq!(c.call::<Info>("bad.byte", ()).unwrap(), Info { id: "a\u{FFFD}".into() });
    }

    // json.Marshal sends a json.RawMessage as written, compacted, even where serde_json can't
    // read it back as a Value (Go 1.27 sends both of these).
    #[test]
    fn raw_params_go_as_written() {
        #[derive(Serialize)]
        struct Bundle {
            bundle: Box<RawValue>,
            parent: String,
        }
        for (raw, want) in [
            (
                "{\"format\": \"jaca.overrides\",\n \"rules\":[{\"body\":\"\\ud800 <a>\"}]}",
                r#"{"bundle":{"format":"jaca.overrides","rules":[{"body":"\ud800 \u003ca\u003e"}]},"parent":""}"#,
            ),
            (r#"{"rules":[{"n":1e400}]}"#, r#"{"bundle":{"rules":[{"n":1e400}]},"parent":""}"#),
        ] {
            let params =
                Bundle { bundle: RawValue::from_string(raw.to_string()).unwrap(), parent: String::new() };
            let (c, d) = pair();
            let t = thread::spawn(move || c.call_raw("overrides.import", params, Duration::from_millis(50)));
            let mut line = String::new();
            BufReader::new(d).read_line(&mut line).unwrap();
            assert_eq!(
                line,
                format!(
                    "{{\"id\":1,\"jsonrpc\":\"2.0\",\"method\":\"overrides.import\",\"params\":{want}}}\n"
                )
            );
            let _ = t.join();
        }
        assert_eq!(params_json(&()).unwrap(), None);
        assert_eq!(
            params_json(&serde_json::json!({"b": 1, "a": "<"})).unwrap().as_deref(),
            Some(r#"{"a":"<","b":1}"#)
        );
    }

    // net.Dial's *net.OpError text (Go 1.27).
    #[test]
    fn dial_error_reads_as_go() {
        let dir = std::env::temp_dir().join(format!("jaca-dial-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("jacad.sock");
        drop(std::os::unix::net::UnixListener::bind(&sock).unwrap());
        let _dir = EnvGuard::set("JACA_DAEMON_DIR", &dir.to_string_lossy());
        let _bin = EnvGuard::set("JACAD_PATH", "/usr/bin/true");
        let err = dial().err().unwrap();
        assert_eq!(err.to_string(), format!("dial unix {}: connect: connection refused", sock.display()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // exec.Command looks a bare JACAD_PATH up in $PATH: Go's error, then ": " and the empty
    // output (Go 1.27).
    #[test]
    fn a_bare_jacad_name_is_looked_up_in_path() {
        let dir = std::env::temp_dir().join(format!("jaca-bare-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _dir = EnvGuard::set("JACA_DAEMON_DIR", &dir.to_string_lossy());
        let _bin = EnvGuard::set("JACAD_PATH", "Cargo.toml");
        let _path = EnvGuard::set("PATH", "/nonexistent");
        let err = ensure_daemon().unwrap_err();
        assert_eq!(err.to_string(), r#"exec: "Cargo.toml": executable file not found in $PATH: "#);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A failing `jacad call ping` keeps its output bytes: Go 1.27 `ensure` writes
    // "jaca: exit status 3: bad \xe2\x80 x" to stderr, and the panes draw one U+FFFD per bad byte.
    #[test]
    fn a_failing_ping_keeps_the_raw_output_bytes() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("jaca-rawping-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("fj");
        std::fs::write(&fake, "#!/bin/sh\nprintf ' bad \\342\\200 x\\n'\nexit 3\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _dir = EnvGuard::set("JACA_DAEMON_DIR", &dir.to_string_lossy());
        let _bin = EnvGuard::set("JACAD_PATH", &fake.to_string_lossy());
        let err = ensure_daemon().unwrap_err();
        let raw = err.downcast_ref::<RawTextError>().unwrap();
        assert_eq!(raw.raw(), b"exit status 3: bad \xe2\x80 x");
        assert_eq!(err.to_string(), "exit status 3: bad \u{FFFD}\u{FFFD} x");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // CombinedOutput keeps the order the child writes in: an osascript that warns on stderr and
    // then prints the path gives "<warning>\n<path>" (Go 1.27 chooseOpenPath).
    #[test]
    fn open_dialog_output_keeps_the_write_order() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("jaca-osa-order-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("osascript");
        std::fs::write(&fake, "#!/bin/sh\necho warn >&2\nsleep 0.1\necho /tmp/x.json\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("{}:/usr/bin:/bin", dir.display());
        let got = crate::overridesfile::choose_open_path_in(path.as_bytes()).unwrap();
        assert_eq!(got, "warn\n/tmp/x.json");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // strings.TrimSpace stops at a byte that is not valid UTF-8 and trims Unicode spaces.
    #[test]
    fn trim_space_bytes_reads_as_go() {
        assert_eq!(go_trim_space_bytes(b" \t\xc2\xa0a b\xe3\x80\x80\n"), b"a b");
        assert_eq!(go_trim_space_bytes(b"\x80 a \xe2\x80"), b"\x80 a \xe2\x80");
        assert_eq!(go_trim_space_bytes(b"  \n"), b"");
    }

    // filepath.Join(daemonDir(), "jacad.sock") cleans the path, so Go dials a socket under a
    // directory that is named through a missing one (Go 1.27: socketPath "<tmp>/d/jacad.sock",
    // dial err <nil>).
    #[test]
    fn the_socket_path_is_cleaned_like_filepath_join() {
        assert_eq!(socket_path_in(Path::new("/u/missing/../d")), Path::new("/u/d/jacad.sock"));
        assert_eq!(socket_path_in(Path::new("//")), Path::new("/jacad.sock"));
        assert_eq!(socket_path_in(Path::new("a/./b/")), Path::new("a/b/jacad.sock"));
        let dir = std::env::temp_dir().join(format!("jaca-clean-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("d")).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(dir.join("d/jacad.sock")).unwrap();
        let path = socket_path_in(&dir.join("missing/../d"));
        assert!(UnixStream::connect(&path).is_ok(), "{}", path.display());
        drop(listener);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Go's net.Dial fails a path past sockaddr_un's size with EINVAL (Go 1.27: "dial unix
    // /tmp/aaa…/jacad.sock: connect: invalid argument").
    #[test]
    fn a_socket_path_too_long_fails_with_go_text() {
        let path = PathBuf::from(format!("/tmp/{}/jacad.sock", "a".repeat(110)));
        let err = UnixStream::connect(&path).unwrap_err();
        assert_eq!(
            dial_error_text(&path, &err),
            format!("dial unix {}: connect: invalid argument", path.display())
        );
    }
}
