//! The pane runtime (one screen at a time over a jacad connection) and the controls the panes
//! share.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, select, unbounded};
use serde_json::value::RawValue;

use crate::*;

/// Screen is one full-pane view. Its methods run on the pane's loop only.
pub trait Screen {
    fn handle_event(&mut self, ev: Event);
    /// true quits the pane
    fn handle_key(&mut self, k: &[u8]) -> bool;
    fn draw(&mut self);
    /// leave releases what the screen holds in jacad. While the pane keeps running the calls go
    /// off the loop; on exit (wait) they finish before the connection closes.
    fn leave(&mut self, wait: bool);
    /// takes_shift_enter: a screen that acts on Shift+Enter itself while this is true. Every
    /// other screen gets it as Enter, as before the terminal reported it apart (Go's
    /// shiftEnterTaker).
    fn takes_shift_enter(&self) -> bool {
        false
    }
}

/// ScreenRef is a screen as the pane holds it. Screens live on the loop thread only.
pub type ScreenRef = Rc<RefCell<dyn Screen>>;

/// Back returns from a screen that runs inside another (a viewer opened from a picker) to the one
/// that opened it. Go's `back func()`.
pub type Back = Rc<dyn Fn()>;

/// new_screen builds a screen that knows itself: `f` gets the Weak the screen keeps (as `me`) to
/// reach itself from results that arrive later.
pub fn new_screen<T>(f: impl FnOnce(Weak<RefCell<T>>) -> T) -> Rc<RefCell<T>> {
    Rc::new_cyclic(|me| RefCell::new(f(me.clone())))
}

/// with_mut runs f on the object behind `me`, if it still exists and is not borrowed. False when
/// it did not run. This is how a result reaches the screen that asked for it.
pub fn with_mut<T: ?Sized>(me: &Weak<RefCell<T>>, f: impl FnOnce(&mut T)) -> bool {
    let Some(rc) = me.upgrade() else { return false };
    let Ok(mut target) = rc.try_borrow_mut() else { return false };
    f(&mut target);
    true
}

type Job = Box<dyn FnOnce(Box<dyn Any + Send>)>;
type Done = (u64, Box<dyn Any + Send>);

/// far_future stands for a deadline past what Instant holds: a timer that never fires.
fn far_future() -> Instant {
    Instant::now() + Duration::from_secs(100 * 365 * 24 * 60 * 60)
}

/// run_timers is a pane's timer thread: it posts each timer's job id to the loop when its time
/// comes. It ends when the pane drops its sender, or when the pane has quit.
fn run_timers(rx: Receiver<(Instant, u64)>, work: Sender<Done>, done: Arc<AtomicBool>) {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    let mut due: BinaryHeap<Reverse<(Instant, u64)>> = BinaryHeap::new();
    loop {
        let next = match due.peek() {
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(Reverse((at, _))) => rx.recv_timeout(at.saturating_duration_since(Instant::now())),
        };
        match next {
            Ok(t) => due.push(Reverse(t)),
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }
        let now = Instant::now();
        while let Some(Reverse((at, id))) = due.peek().copied() {
            if at > now {
                break;
            }
            due.pop();
            if done.load(Ordering::SeqCst) {
                return;
            }
            let _ = work.send((id, Box::new(())));
        }
    }
}

/// WorkPanicked is the result a go() worker sends when its work panicked: the loop drops the job
/// without running it.
struct WorkPanicked;

/// PaneReply is the Send end of one job Pane::later registered (Go's p.post from a worker).
/// Dropped without a send, it still reports back, so the job leaves `jobs`.
pub struct PaneReply {
    id: u64,
    tx: Option<Sender<Done>>,
    done: Arc<AtomicBool>,
}

impl PaneReply {
    /// send runs the job's closure with r on the loop. Nothing runs when the pane has quit.
    pub fn send<R: Send + 'static>(mut self, r: R) {
        self.report(Box::new(r));
    }

    fn report(&mut self, r: Box<dyn Any + Send>) {
        if let Some(tx) = self.tx.take()
            && !self.done.load(Ordering::SeqCst)
        {
            let _ = tx.send((self.id, r));
        }
    }
}

impl Drop for PaneReply {
    fn drop(&mut self) {
        self.report(Box::new(WorkPanicked));
    }
}

/// Pane runs one screen at a time over a jacad connection: the shared loop of the pickers and
/// viewers. A Pane is a cheap handle (clone it); it stays on the loop thread.
#[derive(Clone)]
pub struct Pane(Rc<PaneInner>);

struct PaneInner {
    c: Arc<Client>,
    screen: RefCell<Option<ScreenRef>>,
    quit: Cell<bool>,      // set by a screen (from a result) to end the pane
    done: Arc<AtomicBool>, // set when the pane exits: results that arrive later are dropped
    // Finished work and due timers, by job id. The closures to run for them stay here, on the
    // loop thread; only the ids and the work's results cross threads.
    work_tx: Sender<Done>,
    work_rx: Receiver<Done>,
    jobs: RefCell<HashMap<u64, Job>>,
    next_job: Cell<u64>,
    // The pane's timer thread, started by the first after(): one thread holds every pending
    // timer (as Go's runtime does for time.AfterFunc), and it ends when the pane is dropped.
    timers: std::cell::OnceCell<Sender<(Instant, u64)>>,
    // The open session's id and the method that closes it, for the signal path, which runs off
    // the loop.
    live: Arc<Mutex<(String, String)>>,
}

impl Pane {
    /// new is a running pane over c.
    pub fn new(c: Arc<Client>) -> Pane {
        let (work_tx, work_rx) = unbounded();
        Pane(Rc::new(PaneInner {
            c,
            screen: RefCell::new(None),
            quit: Cell::new(false),
            done: Arc::new(AtomicBool::new(false)),
            work_tx,
            work_rx,
            jobs: RefCell::new(HashMap::new()),
            next_job: Cell::new(0),
            timers: std::cell::OnceCell::new(),
            live: Arc::new(Mutex::new((String::new(), String::new()))),
        }))
    }

    /// quit_pane is a pane that has quit, with a closed client, as the Go tests build one:
    /// work still runs, but its results are dropped.
    pub fn quit_pane() -> Pane {
        Pane::quit_with(Client::closed_client())
    }

    /// quit_with is quit_pane over the given client (a fake jacad in tests).
    pub fn quit_with(c: Arc<Client>) -> Pane {
        let p = Pane::new(c);
        p.0.done.store(true, Ordering::SeqCst);
        p
    }

    /// client is the connection to jacad.
    pub fn client(&self) -> Arc<Client> {
        Arc::clone(&self.0.c)
    }

    /// go runs work off the loop, then `then` with its result on the loop. False when the pane
    /// has quit: work still runs (as a goroutine would) but `then` never does.
    pub fn go<R: Send + 'static>(
        &self,
        work: impl FnOnce() -> R + Send + 'static,
        then: impl FnOnce(R) + 'static,
    ) -> bool {
        let id = self.register(Box::new(move |any: Box<dyn Any + Send>| {
            if let Ok(r) = any.downcast::<R>() {
                then(*r);
            }
        }));
        let tx = self.0.work_tx.clone();
        let done = Arc::clone(&self.0.done);
        thread::spawn(move || {
            // A panic in work still reports back, so its job (and any guard `then` holds) is
            // dropped on the loop instead of staying in `jobs` until the pane exits.
            let r: Box<dyn Any + Send> = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)) {
                Ok(r) => Box::new(r),
                Err(_) => Box::new(WorkPanicked),
            };
            if let Some(id) = id
                && !done.load(Ordering::SeqCst)
            {
                let _ = tx.send((id, r));
            }
        });
        id.is_some()
    }

    /// later registers `then` on the loop and returns the handle that runs it: work that runs
    /// elsewhere (a queue worker) sends its result through the handle, with no thread waiting
    /// for it. A handle dropped unsent drops the job. None when the pane has quit.
    pub fn later<R: Send + 'static>(&self, then: impl FnOnce(R) + 'static) -> Option<PaneReply> {
        let id = self.register(Box::new(move |any: Box<dyn Any + Send>| {
            if let Ok(r) = any.downcast::<R>() {
                then(*r);
            }
        }))?;
        Some(PaneReply { id, tx: Some(self.0.work_tx.clone()), done: Arc::clone(&self.0.done) })
    }

    /// post runs f on the loop at its next turn. False when the pane has quit, so f never runs.
    pub fn post(&self, f: impl FnOnce() + 'static) -> bool {
        let Some(id) = self.register(Box::new(move |_| f())) else { return false };
        let _ = self.0.work_tx.send((id, Box::new(())));
        true
    }

    /// after runs f on the loop once d has passed (time.AfterFunc, then post). Nothing runs when
    /// the pane has quit by then.
    pub fn after(&self, d: Duration, f: impl FnOnce() + 'static) -> bool {
        let Some(id) = self.register(Box::new(move |_| f())) else { return false };
        let due = Instant::now().checked_add(d).unwrap_or_else(far_future);
        let timers = self.0.timers.get_or_init(|| {
            let (tx, rx) = unbounded();
            let (work, done) = (self.0.work_tx.clone(), Arc::clone(&self.0.done));
            thread::spawn(move || run_timers(rx, work, done));
            tx
        });
        let _ = timers.send((due, id));
        true
    }

    fn register(&self, job: Job) -> Option<u64> {
        if self.done() {
            return None;
        }
        let id = self.0.next_job.get() + 1;
        self.0.next_job.set(id);
        self.0.jobs.borrow_mut().insert(id, job);
        Some(id)
    }

    /// run_done runs the closure for one finished job. Nothing borrows a screen while it runs.
    fn run_done(&self, (id, result): Done) {
        let job = self.0.jobs.borrow_mut().remove(&id);
        if let Some(job) = job
            && !result.is::<WorkPanicked>()
        {
            job(result);
        }
    }

    /// run_ready runs the results that have already arrived, without waiting, and says how many
    /// ran. Tests drive a pane that has not quit with it.
    pub fn run_ready(&self) -> usize {
        let mut n = 0;
        while let Ok(done) = self.0.work_rx.try_recv() {
            self.run_done(done);
            n += 1;
        }
        n
    }

    /// run_next waits up to timeout for the next result and runs it. False when none came.
    pub fn run_next(&self, timeout: Duration) -> bool {
        match self.0.work_rx.recv_timeout(timeout) {
            Ok(done) => {
                self.run_done(done);
                true
            }
            Err(_) => false,
        }
    }

    /// set_quit ends the pane once the current result has run (Go's `p.quit = true`).
    pub fn set_quit(&self) {
        self.0.quit.set(true);
    }

    pub fn quit(&self) -> bool {
        self.0.quit.get()
    }

    /// done reports whether the pane has exited (Go's closed `done` channel).
    pub fn done(&self) -> bool {
        self.0.done.load(Ordering::SeqCst)
    }

    fn mark_done(&self) {
        self.0.done.store(true, Ordering::SeqCst);
        self.0.jobs.borrow_mut().clear();
    }

    /// set_screen makes s the screen the pane shows and sends keys to (Go's `p.screen = s`).
    pub fn set_screen(&self, s: ScreenRef) {
        *self.0.screen.borrow_mut() = Some(s);
    }

    /// screen is the screen the pane shows.
    pub fn screen(&self) -> Option<ScreenRef> {
        self.0.screen.borrow().clone()
    }

    /// is_screen reports whether s is the screen the pane shows (Go's `p.screen == screen(s)`).
    pub fn is_screen<T: ?Sized>(&self, s: &Rc<RefCell<T>>) -> bool {
        self.screen().is_some_and(|cur| std::ptr::addr_eq(Rc::as_ptr(&cur), Rc::as_ptr(s)))
    }

    /// set_live records the session jacad holds for this pane ("" for none) and the method that
    /// closes it (logs.close, network.close).
    pub fn set_live(&self, close_method: &str, id: &str) {
        *lock(&self.0.live) = (close_method.to_string(), id.to_string());
    }

    /// live is the session set_live recorded: (close method, id). Tests read it as Go's tests
    /// read `p.liveClose` and `p.liveID`.
    pub fn live(&self) -> (String, String) {
        lock(&self.0.live).clone()
    }

    fn with_screen(&self, f: impl FnOnce(&mut dyn Screen)) {
        let Some(s) = self.screen() else { return };
        let Ok(mut s) = s.try_borrow_mut() else { return };
        f(&mut *s);
    }
}

/// run_pane drives the screen `first` returns until a key quits it or jacad goes away.
pub fn run_pane(c: Arc<Client>, first: impl FnOnce(&Pane) -> ScreenRef) -> i32 {
    let p = Pane::new(Arc::clone(&c));
    use_system_repeat();
    let s = first(&p);
    p.set_screen(s);
    // On the way out: the terminal is restored first, then the screen releases what it holds,
    // then the pane is marked done.
    let finish = |p: &Pane| {
        p.with_screen(|s| s.leave(true));
        p.mark_done();
    };
    let restore = match enter_raw() {
        Ok(restore) => restore,
        Err(e) => {
            eprintln!("jaca: not a terminal: {e}");
            finish(&p);
            return 1;
        }
    };
    // Go's defers run while a panic unwinds the loop too. The hook restores the terminal before
    // the panic is printed; the guard then releases the screen and exits 2, as Go does.
    let loop_thread = thread::current().id();
    let hook_restore = Arc::clone(&restore);
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if thread::current().id() == loop_thread {
            hook_restore();
        }
        prev_hook(info);
    }));
    let _teardown = Teardown { p: p.clone(), restore: Arc::clone(&restore) };
    pane_loop(&p, &c, &restore)
}

/// Teardown is run_pane's deferred exit: restore the terminal, release the screen's session,
/// mark the pane done. It runs on a normal return and while a panic unwinds the loop.
struct Teardown {
    p: Pane,
    restore: Restore,
}

impl Drop for Teardown {
    fn drop(&mut self) {
        (self.restore)();
        self.p.with_screen(|s| s.leave(true));
        self.p.mark_done();
        if thread::panicking() {
            std::process::exit(2);
        }
    }
}

fn pane_loop(p: &Pane, c: &Arc<Client>, restore: &Restore) -> i32 {
    // A signal (Herdr closing the pane) skips the normal exit: close the session there too, or
    // it streams in jacad until the orphan reaper runs. A logs.open still in flight has no id
    // yet; that session is left to the reaper.
    {
        let live = Arc::clone(&p.0.live);
        let c = Arc::clone(c);
        on_signal_exit(Box::new(move || {
            let (method, id) = lock(&live).clone();
            if !id.is_empty() {
                let _ = c.call_timeout::<Ignore>(&method, serde_json::json!({ "id": id }), TEARDOWN_TIMEOUT);
            }
        }));
    }

    paint(MOUSE_ON);
    let (keys_tx, keys) = crossbeam_channel::bounded::<Vec<u8>>(16);
    thread::spawn(move || read_raw_keys(keys_tx));
    let resize = resize_signals();
    let tick = crossbeam_channel::tick(Duration::from_millis(100));
    let work = p.0.work_rx.clone();

    // Keys, results and resizes redraw at once; events only mark the pane dirty and the tick
    // draws, so a chatty device costs one frame per tick rather than one per batch.
    p.with_screen(|s| s.draw());
    let mut dirty = false;
    loop {
        select! {
            recv(c.events) -> ev => {
                if let Ok(ev) = ev {
                    p.with_screen(|s| s.handle_event(ev));
                }
                dirty = true;
                continue;
            }
            recv(c.closed) -> _ => {
                restore();
                eprintln!("jaca: jacad closed the connection");
                return 1;
            }
            recv(keys) -> k => {
                let Ok(k) = k else { return 0 };
                let mut quit = false;
                p.with_screen(|s| {
                    let k = key_for(&*s, &k);
                    quit = s.handle_key(&k);
                });
                if quit {
                    return 0;
                }
            }
            recv(work) -> done => {
                if let Ok(done) = done {
                    p.run_done(done);
                }
                if p.quit() {
                    return 0;
                }
            }
            recv(resize) -> _ => refresh_term_size(),
            recv(tick) -> _ => {
                if !dirty {
                    continue;
                }
            }
        }
        p.with_screen(|s| s.draw());
        dirty = false;
    }
}

/// resize_signals delivers a value on each SIGWINCH. A pane that can't watch for them still runs;
/// it keeps the size it read on entering raw mode.
fn resize_signals() -> Receiver<()> {
    let (tx, rx) = crossbeam_channel::bounded(1);
    if let Ok(mut signals) = signal_hook::iterator::Signals::new([signal_hook::consts::SIGWINCH]) {
        thread::spawn(move || {
            for _ in signals.forever() {
                let _ = tx.try_send(());
            }
        });
    }
    rx
}

/// key_for is the key a screen gets for k.
pub fn key_for(s: &dyn Screen, k: &[u8]) -> Vec<u8> {
    if !is_shift_enter(k) {
        return k.to_vec();
    }
    if s.takes_shift_enter() {
        return k.to_vec();
    }
    vec![b'\r']
}

/// CallFn is a call to jacad: method, params, timeout → the raw result (None for none). The live
/// one is Client::call_raw; tests answer with JSON text.
pub type CallFn = Arc<dyn Fn(&str, serde_json::Value, Duration) -> Res<Option<Box<RawValue>>> + Send + Sync>;

/// Then is what off-loop work returns to run on the loop with its owner (Go's `func()` that
/// `spawn`'s work returns).
pub type Then<O> = Box<dyn FnOnce(&mut O) + Send>;

/// Work runs off the loop and returns what to do with the result on the loop.
pub type Work<O> = Box<dyn FnOnce() -> Then<O> + Send>;

/// OwnerAfterFn runs a function with the owner on the pane's loop once a duration has passed.
pub type OwnerAfterFn<O> = Rc<dyn Fn(Duration, Box<dyn FnOnce(&mut O)>)>;

/// SpawnFn runs work off the loop and what it returns on the loop, with the owner.
pub type SpawnFn<O> = Rc<dyn Fn(&mut O, Work<O>)>;

/// Calls is the clock and the calls to jacad a screen uses, replaced in tests: the `now`,
/// `after`, `call` and `spawn` fields of Go's toolPane, cloudCalls and dbViewer. `O` is the
/// object the results go to.
pub struct Calls<O: 'static> {
    /// now is the clock (go_now_mono when live: arm windows, toasts and key repeats follow elapsed
    /// time, as Go's monotonic reading does).
    pub now: Rc<dyn Fn() -> GoTime>,
    /// wall is the wall clock (go_now when live), for a time compared with a date from jacad:
    /// Go's Sub reads the wall clock when one of the two times has no monotonic reading.
    pub wall: Rc<dyn Fn() -> GoTime>,
    /// after runs f with the owner on the pane's loop once d has passed.
    pub after: OwnerAfterFn<O>,
    /// call makes a call to jacad; it runs off the loop, inside work.
    pub call: CallFn,
    /// spawn runs work off the loop and what it returns on the loop, with the owner. Tests run
    /// both in place (Go's `spawn = func(work) { work()() }`), which is why it takes the owner.
    pub spawn: SpawnFn<O>,
}

impl<O: 'static> Clone for Calls<O> {
    fn clone(&self) -> Self {
        Calls {
            now: Rc::clone(&self.now),
            wall: Rc::clone(&self.wall),
            after: Rc::clone(&self.after),
            call: Arc::clone(&self.call),
            spawn: Rc::clone(&self.spawn),
        }
    }
}

impl<O: 'static> Calls<O> {
    /// live is the real clock and calls over the pane's connection, with results going to the
    /// object behind `me`. A result that arrives after the pane quit is dropped: these calls
    /// leave nothing open in jacad.
    pub fn live(p: &Pane, me: Weak<RefCell<O>>) -> Calls<O> {
        let c = p.client();
        let (pa, ma) = (p.clone(), me.clone());
        let (ps, ms) = (p.clone(), me);
        Calls {
            now: Rc::new(go_now_mono),
            wall: Rc::new(go_now),
            after: Rc::new(move |d, f| {
                let me = ma.clone();
                pa.after(d, move || {
                    with_mut(&me, f);
                });
            }),
            call: Arc::new(move |method, params, timeout| c.call_raw(method, params, timeout)),
            spawn: Rc::new(move |_owner, work| {
                let me = ms.clone();
                ps.go(work, move |then| {
                    with_mut(&me, then);
                });
            }),
        }
    }

    /// spawn_on runs work for owner through the spawn seam.
    pub fn spawn_on(&self, owner: &mut O, work: impl FnOnce() -> Then<O> + Send + 'static) {
        let spawn = Rc::clone(&self.spawn);
        spawn(owner, Box::new(work));
    }

    /// after_on runs f with the owner once d has passed, through the after seam.
    pub fn after_on(&self, d: Duration, f: impl FnOnce(&mut O) + 'static) {
        (self.after)(d, Box::new(f));
    }
}

/// call_with makes a call through a CallFn and decodes its result like Client::call (a null
/// result is T's default; a missing one fails unless T is Ignore).
pub fn call_with<T: serde::de::DeserializeOwned + Default>(
    call: &CallFn,
    method: &str,
    params: impl serde::Serialize,
    timeout: Duration,
) -> Res<T> {
    let params = serde_json::to_value(params)?;
    // Ok(None) is a test seam that left `out` untouched; the live seam fails a missing result.
    decode_result(call(method, params, timeout))
}

// ---------------------------------------------------------------------------------------------
// The rest of ui.go (clampIndex onwards) is ported below.
// ---------------------------------------------------------------------------------------------

/// clamp_index keeps a selection inside 0..<n (0 for an empty list).
pub fn clamp_index(i: i64, n: i64) -> i64 {
    i.min(n - 1).max(0)
}

/// follow_window is the first item to draw when the list was drawn from start before: it moves
/// only as far as it takes to keep selected inside room items, so a change that leaves the
/// selection in view (a toggle, a click on a visible row) leaves the list where it was scrolled.
pub fn follow_window(start: i64, selected: i64, room: i64, n: i64) -> i64 {
    let room = room.max(1);
    let mut start = start;
    if selected < start {
        start = selected;
    } else if selected >= start + room {
        start = selected - room + 1;
    }
    // A shorter list (a rule removed) shows as many items as fit.
    start.min(n - room).max(0)
}

/// list_window is the first row to draw so that selected stays inside room rows.
pub fn list_window(selected: i64, room: i64) -> i64 {
    if selected >= room {
        return selected - room + 1;
    }
    0
}

/// row_marker is the two cells in front of a list row: a bar on the selected one.
pub fn row_marker(selected: bool) -> String {
    if selected {
        return format!("{SGR_REV} {SGR_RESET} ");
    }
    "  ".to_string()
}

/// list_row draws a list row w cells wide: the selected one as a reversed bar across the whole
/// row (its own colors dropped), the others as they are, indented alike.
pub fn list_row(content: &str, selected: bool, w: i64) -> String {
    if !selected {
        return format!("  {content}");
    }
    format!("{SGR_REV}{SGR_BOLD}{}{SGR_RESET}", fit(&format!("  {}", strip_sgr(content)), w))
}

/// titled_border is a popup's top border w cells wide with its title set into it, the way Herdr
/// titles its own popups. A title too long for the border is left out.
pub fn titled_border(title: &str, w: i64) -> String {
    // The corners, "─ " before the title and a space after it leave the rest for the rule.
    let rest = w - 5 - cell_width(title);
    if rest < 1 {
        return format!("╭{}╮", "─".repeat((w - 2).max(0) as usize));
    }
    format!("╭─ {SGR_BOLD}{title}{SGR_RESET} {}╮", "─".repeat(rest as usize))
}

/// PressGuard keeps a held key from pressing a confirming control over and over. A terminal
/// sends a held key as a stream of the same key, so a two-press confirm would otherwise be armed
/// by the first and confirmed by a repeat, and go on down the list.
///
/// The same key seen again when a repeat is due (key_repeat) is taken for one and does nothing.
/// Any other second press of the same key waits a moment before it acts, and is dropped when a
/// repeat follows it, in case the timing read from the system is not the terminal's.
///
/// O is the object that holds the guard: a press acts on it, so the guard's methods take it and
/// reach the guard inside it through a GuardOf (Go's closures over the guard and its owner).
pub struct PressGuard<O> {
    pub key: Vec<u8>,
    pub last: GoTime,
    pub kind: PressKind,
    pub pending: Option<PressAct<O>>,
    /// when the press that waits was made
    pub at: GoTime,
    /// that time, while it acts
    pub acting: GoTime,
    pub gen_: i64,
}

impl<O> Default for PressGuard<O> {
    fn default() -> Self {
        PressGuard {
            key: Vec::new(),
            last: go_zero_time(),
            kind: PressKind::PressFirst,
            pending: None,
            at: go_zero_time(),
            acting: go_zero_time(),
            gen_: 0,
        }
    }
}

/// PressAct is a press that acts on the guard's owner.
pub type PressAct<O> = Box<dyn FnOnce(&mut O)>;

/// GuardOf reaches the PressGuard inside its owner, e.g. `|v: &mut Viewer| &mut v.guard`.
pub type GuardOf<O> = fn(&mut O) -> &mut PressGuard<O>;

/// AfterFn runs f with the owner once d has passed (the `after` of Calls).
pub type AfterFn<O> = dyn Fn(Duration, Box<dyn FnOnce(&mut O)>);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PressKind {
    /// a key other than the last one, or the same one long after
    #[default]
    PressFirst,
    /// the same key again: a second press
    PressAgain,
    /// the same key when a repeat was due: a held key
    PressRepeat,
}

/// RepeatTiming is how a held key repeats: the delay before the first repeat and the interval
/// between the following ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RepeatTiming {
    pub delay: Duration,
    pub interval: Duration,
}

/// KEY_REPEAT is macOS's timing out of the box, until use_system_repeat has read this Mac's.
pub static KEY_REPEAT: Mutex<RepeatTiming> =
    Mutex::new(RepeatTiming { delay: Duration::from_millis(375), interval: Duration::from_millis(90) });

/// key_repeat is the key repeat timing in use.
pub fn key_repeat() -> RepeatTiming {
    *lock(&KEY_REPEAT)
}

/// set_key_repeat replaces the key repeat timing (Go's `keyRepeat = repeatTiming{d, i}`).
pub fn set_key_repeat(t: RepeatTiming) {
    *lock(&KEY_REPEAT) = t;
}

/// use_system_repeat reads the key repeat settings (the global InitialKeyRepeat and KeyRepeat
/// defaults, in 15 ms steps). One that is not set, or can't be read in time, keeps its default.
pub fn use_system_repeat() {
    let read = |name: &str, into: &mut Duration| {
        let Some(out) = defaults_read(name, Duration::from_millis(300), Duration::from_millis(100)) else {
            return;
        };
        if let Ok(steps) = out.trim().parse::<i64>()
            && steps > 0
            && steps < 100000
        {
            *into = Duration::from_millis(steps as u64 * 15);
        }
    };
    let mut timing = key_repeat();
    read("InitialKeyRepeat", &mut timing.delay);
    read("KeyRepeat", &mut timing.interval);
    set_key_repeat(timing);
}

/// defaults_read is the output of `defaults read -g name`, or None when it fails or doesn't end
/// within timeout (it is killed then). Its output is waited for wait_delay more once it has
/// exited (Go's WaitDelay).
fn defaults_read(name: &str, timeout: Duration, wait_delay: Duration) -> Option<String> {
    use std::os::unix::ffi::OsStrExt;
    defaults_read_in(std::env::var_os("PATH").unwrap_or_default().as_bytes(), name, timeout, wait_delay)
}

/// defaults_read_in is defaults_read with `defaults` looked up in the PATH value path. As
/// exec.CommandContext does, it refuses a program found through a relative directory.
fn defaults_read_in(path: &[u8], name: &str, timeout: Duration, wait_delay: Duration) -> Option<String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::Instant;
    let defaults = crate::support::look_path_in(path, "defaults").ok()?;
    let mut child = Command::new(defaults)
        .args(["read", "-g", name])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take();
    let (tx, rx) = crossbeam_channel::bounded::<Vec<u8>>(1);
    thread::spawn(move || {
        let mut out = Vec::new();
        if let Some(mut stdout) = stdout {
            let _ = stdout.read_to_end(&mut out);
        }
        let _ = tx.send(out);
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(2)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    if !status.success() {
        return None;
    }
    let out = rx.recv_timeout(wait_delay).ok()?;
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// RAPID is under any repeat interval a person would also press at.
pub const RAPID: Duration = Duration::from_millis(150);

/// scaled is d * num / den, in whole nanoseconds as Go's Duration arithmetic does.
fn scaled(d: Duration, num: u128, den: u128) -> Duration {
    let nanos = d.as_nanos() * num / den;
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

impl RepeatTiming {
    /// due reports whether a key seen since after itself comes when a repeat would: right after
    /// (a fast repeat), an interval after, or the first delay after.
    pub fn due(&self, since: Duration) -> bool {
        since < RAPID
            || (since >= scaled(self.interval, 2, 3) && since <= scaled(self.interval, 4, 3))
            || (since >= self.delay.saturating_sub(Duration::from_millis(40))
                && since <= self.delay.saturating_add(Duration::from_millis(60)))
    }

    /// wait is how long a second press waits for a repeat to follow it: past the next repeat, so
    /// a repeat that came early or late and was taken for a press is still dropped by the one
    /// after.
    pub fn wait(&self) -> Duration {
        RAPID.max(scaled(self.interval, 4, 3)).min(ARM_WINDOW)
    }
}

impl<O: 'static> PressGuard<O> {
    /// note records a key press, whoever handles it. A press that was waiting acts first, unless
    /// this key is its repeat: then it is dropped.
    pub fn note(owner: &mut O, guard: GuardOf<O>, k: &[u8], now: GoTime) {
        let g = guard(owner);
        let since = sub_time(&now, &g.last);
        let arm = chrono::TimeDelta::from_std(ARM_WINDOW).unwrap_or(chrono::TimeDelta::MAX);
        // A key seen before the last one (the clock went back) is under RAPID: a repeat.
        let due = since < chrono::TimeDelta::zero() || key_repeat().due(to_std_duration(since));
        if k != g.key.as_slice() || since >= arm {
            PressGuard::flush(owner, guard);
            guard(owner).kind = PressKind::PressFirst;
        } else if due {
            g.pending = None;
            g.kind = PressKind::PressRepeat;
        } else {
            PressGuard::flush(owner, guard);
            guard(owner).kind = PressKind::PressAgain;
        }
        let g = guard(owner);
        (g.key, g.last) = (k.to_vec(), now);
        g.gen_ += 1;
    }

    /// press runs act for the key just noted: at once for a first press, after the wait for a
    /// second one, never for a repeat.
    pub fn press(owner: &mut O, guard: GuardOf<O>, after: &AfterFn<O>, act: impl FnOnce(&mut O) + 'static) {
        match guard(owner).kind {
            PressKind::PressFirst => act(owner),
            PressKind::PressAgain => {
                let g = guard(owner);
                let gen_ = g.gen_;
                g.pending = Some(Box::new(act));
                g.at = g.last;
                after(
                    key_repeat().wait(),
                    Box::new(move |o: &mut O| {
                        if guard(o).gen_ == gen_ {
                            PressGuard::flush(o, guard);
                        }
                    }),
                );
            }
            PressKind::PressRepeat => {}
        }
    }

    /// flush runs the press that was waiting, before something else is handled.
    pub fn flush(owner: &mut O, guard: GuardOf<O>) {
        let g = guard(owner);
        if let Some(act) = g.pending.take() {
            g.acting = g.at;
            act(owner);
            guard(owner).acting = go_zero_time();
        }
    }
}

impl<O> PressGuard<O> {
    /// drop forgets the press that was waiting: a click came in, and the rows may not be the
    /// same.
    #[allow(clippy::should_implement_trait)]
    pub fn drop(&mut self) {
        self.pending = None;
    }

    /// pressed is when the press now acting was made: now, unless it waited.
    pub fn pressed(&self, now: GoTime) -> GoTime {
        if !is_zero_time(&self.acting) {
            return self.acting;
        }
        now
    }
}

/// Snackbar is a short notice over the bottom of a pane, for something done that leaves nothing
/// else to see (a copy).
#[derive(Debug, Clone, PartialEq)]
pub struct Snackbar {
    pub text: String,
    pub until: GoTime,
}

impl Default for Snackbar {
    fn default() -> Self {
        Snackbar { text: String::new(), until: go_zero_time() }
    }
}

pub const SNACK_LIFE: Duration = Duration::from_millis(1600);

impl Snackbar {
    /// show puts text up for SNACK_LIFE. The pane is drawn again when it lapses.
    pub fn show(&mut self, p: &Pane, text: &str) {
        (self.text, self.until) = (text.to_string(), add_duration(go_now_mono(), SNACK_LIFE));
        p.after(SNACK_LIFE + Duration::from_millis(10), || {});
    }

    /// over draws the notice onto a frame, in the style of the popups' button, centered two rows
    /// above the status bar. A frame with no room for it is left as it is.
    pub fn over(&mut self, frame: Vec<String>, rows: i64, cols: i64) -> Vec<String> {
        if self.text.is_empty() || go_now_mono() >= self.until {
            self.text.clear();
            return frame;
        }
        let label = format!(" {} ", self.text);
        if rows < 4 || cell_width(&label) > cols {
            return frame;
        }
        overlay(frame, &[close_button(&label)], rows - 3, (cols - cell_width(&label)) / 2)
    }
}

/// COPIED_NOTICE is the notice for a copy, the app's.
pub const COPIED_NOTICE: &str = "Copied";

pub fn is_enter(k: &[u8]) -> bool {
    k.len() == 1 && (k[0] == b'\r' || k[0] == b'\n')
}

pub fn is_esc(k: &[u8]) -> bool {
    k.len() == 1 && k[0] == 0x1b
}

/// is_shift_enter is Shift+Enter as a terminal reports it once modifyOtherKeys is on (enter_raw),
/// or under the kitty keyboard protocol. Without either it arrives as a plain Enter.
pub fn is_shift_enter(k: &[u8]) -> bool {
    k == b"\x1b[27;2;13~" || k == b"\x1b[13;2u"
}

// Go's shiftEnterTaker (a screen that acts on Shift+Enter itself while takesShiftEnter is true)
// is Screen::takes_shift_enter, and keyFor is key_for, both above.

/// is_arrow_up and is_arrow_down are the arrow keys alone, for lists under a text field (where j
/// and k are text).
pub fn is_arrow_up(k: &[u8]) -> bool {
    k.len() >= 3 && k[0] == 0x1b && k[1] == b'[' && k[2] == b'A'
}

pub fn is_arrow_down(k: &[u8]) -> bool {
    k.len() >= 3 && k[0] == 0x1b && k[1] == b'[' && k[2] == b'B'
}

pub fn is_page_up(k: &[u8]) -> bool {
    k.len() >= 4 && k[0] == 0x1b && k[1] == b'[' && k[2] == b'5' && k[3] == b'~'
}

/// is_shift_page_down is Shift+PgDn, which terminals send as PgDn with modifier 2.
pub fn is_shift_page_down(k: &[u8]) -> bool {
    k == b"\x1b[6;2~"
}

pub fn is_page_down(k: &[u8]) -> bool {
    k.len() >= 4 && k[0] == 0x1b && k[1] == b'[' && k[2] == b'6' && k[3] == b'~'
}

/// TextInput is a one-line text field with a cursor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextInput {
    pub text: Vec<char>,
    /// the cursor, 0..len(text)
    pub pos: i64,
}

impl std::fmt::Display for TextInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.string())
    }
}

impl TextInput {
    /// string is the text (Go's String method).
    pub fn string(&self) -> String {
        self.text.iter().collect()
    }

    /// set replaces the text and puts the cursor at its end.
    pub fn set(&mut self, s: &str) {
        self.text = s.chars().collect();
        self.pos = self.text.len() as i64;
    }

    /// len is the text's length in characters.
    fn len(&self) -> i64 {
        self.text.len() as i64
    }

    /// is_word_at is whether the character at i is a word's.
    fn is_word_at(&self, i: i64) -> bool {
        usize::try_from(i).ok().and_then(|i| self.text.get(i)).is_some_and(|&r| is_word_rune(r))
    }

    /// word_start is where the word before the cursor starts.
    fn word_start(&self) -> i64 {
        let mut c = self.pos;
        while c > 0 && !self.is_word_at(c - 1) {
            c -= 1;
        }
        while c > 0 && self.is_word_at(c - 1) {
            c -= 1;
        }
        c
    }

    /// cut_text removes text[from..to] and leaves the cursor at from. False when there is nothing
    /// to remove.
    fn cut_text(&mut self, from: i64, to: i64) -> bool {
        if from < 0 || from >= to || to > self.len() {
            return false;
        }
        self.text.drain(from as usize..to as usize);
        self.pos = from;
        true
    }

    /// handle applies an editing key and reports whether the text changed. Text inserts at the
    /// cursor. Left, Right, Home and End move it (by word with Alt or Ctrl); Ctrl-A and Ctrl-E are
    /// Home and End. Backspace and Delete remove a character, Alt+Backspace or Ctrl-W the word
    /// before the cursor, Ctrl-U everything. Other escape sequences are ignored.
    pub fn handle(&mut self, k: &[u8]) -> bool {
        let Some(&k0) = k.first() else { return false };
        self.pos = self.pos.min(self.len()).max(0);
        if let Some(key) = decode_nav(k) {
            match key.dir.as_str() {
                "left" => {
                    if key.word {
                        self.pos = self.word_start();
                    } else {
                        self.pos = (self.pos - 1).max(0);
                    }
                }
                "right" => {
                    if key.word {
                        while self.pos < self.len() && !self.is_word_at(self.pos) {
                            self.pos += 1;
                        }
                        while self.pos < self.len() && self.is_word_at(self.pos) {
                            self.pos += 1;
                        }
                    } else {
                        self.pos = self.len().min(self.pos + 1);
                    }
                }
                "home" => self.pos = 0,
                "end" => self.pos = self.len(),
                "delete" => return self.cut_text(self.pos, self.len().min(self.pos + 1)),
                _ => {}
            }
            return false;
        }
        if k0 == 0x1b {
            return k == b"\x1b\x7f" && self.cut_text(self.word_start(), self.pos); // Alt+Backspace
        }
        if k.len() == 1 {
            match k0 {
                0x7f | 0x08 => return self.cut_text(self.pos - 1, self.pos),
                0x17 => return self.cut_text(self.word_start(), self.pos),
                0x15 => {
                    self.pos = self.len();
                    return self.cut_text(0, self.pos);
                }
                0x01 => {
                    self.pos = 0;
                    return false;
                }
                0x05 => {
                    self.pos = self.len();
                    return false;
                }
                _ => {}
            }
        }
        let mut changed = false;
        let mut rest = k;
        while !rest.is_empty() {
            let (r, size) = utf8_decode_rune(rest);
            rest = rest.get(size.max(1)..).unwrap_or(&[]);
            if r == '\u{FFFD}' || (r as u32) < 0x20 || r as u32 == 0x7f {
                continue;
            }
            let at = self.pos.clamp(0, self.len()) as usize;
            self.text.insert(at, r);
            self.pos += 1;
            changed = true;
        }
        changed
    }
}

pub const SGR_UNDER: &str = "\x1b[4m";

/// render_field draws a text field w cells wide: the placeholder while empty, and when focused
/// the cursor as a reversed cell, with the text scrolled to keep it in view. style underlines the
/// field (SGR_UNDER), or is empty for a field that sits inside a box.
pub fn render_field(t: &TextInput, placeholder: &str, focused: bool, w: i64, style: &str) -> String {
    if w <= 0 {
        return String::new();
    }
    if !focused && t.text.is_empty() {
        return format!("{style}{SGR_DIM}{}{SGR_RESET}", fit(placeholder, w));
    }
    if !focused {
        return format!("{style}{}{SGR_RESET}", fit(&sanitize(&t.string()), w));
    }
    if t.text.is_empty() {
        return format!("{SGR_REV} {SGR_RESET}{style}{SGR_DIM}{}{SGR_RESET}", fit(placeholder, w - 1));
    }
    let n = t.text.len() as i64;
    let pos = t.pos.min(n).max(0);
    // Scrolled until the cursor's cell fits: the text before it fills at most w-1 cells.
    let mut start = pos;
    let mut room = w - 1;
    while start > 0 {
        room -= rune_width(t.text[(start - 1) as usize]);
        if room < 0 {
            break;
        }
        start -= 1;
    }
    let mut b = String::new();
    b.push_str(style);
    let mut used = 0;
    for i in start..n {
        let mut r = t.text[i as usize];
        if (r as u32) < 0x20 || r as u32 == 0x7f {
            r = ' ';
        }
        let rw = rune_width(r);
        if used + rw > w {
            break;
        }
        if i == pos {
            b.push_str(&format!("{SGR_RESET}{SGR_REV}{r}{SGR_RESET}{style}"));
        } else {
            b.push(r);
        }
        used += rw;
    }
    if pos == n && used < w {
        b.push_str(&format!("{SGR_RESET}{SGR_REV} {SGR_RESET}{style}"));
        used += 1;
    }
    b + &" ".repeat((w - used).max(0) as usize) + SGR_RESET
}

/// tail_cells is the longest suffix of s (plain text) that fits in w display cells.
pub fn tail_cells(s: &str, w: i64) -> String {
    let rs: Vec<char> = s.chars().collect();
    let mut start = rs.len();
    while start > 0 && cell_width(&rs[start - 1..].iter().collect::<String>()) <= w {
        start -= 1;
    }
    rs[start..].iter().collect()
}

// The expected values below were printed by the Go plugin (ui.go) for the same inputs, key
// sequences and key timings, so these tests pin the port to Go's behavior.
#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::time::Duration;

    use chrono::TimeZone;

    use super::*;

    // Timers share one thread: they fire in deadline order, and a long one does not hold back a
    // short one queued after it.
    #[test]
    fn after_fires_in_deadline_order_on_one_thread() {
        let p = Pane::new(Client::closed_client());
        let order = Rc::new(RefCell::new(Vec::new()));
        for (ms, tag) in [(60_000u64, "long"), (40, "b"), (10, "a")] {
            let o = Rc::clone(&order);
            assert!(p.after(Duration::from_millis(ms), move || o.borrow_mut().push(tag)));
        }
        assert!(p.run_next(Duration::from_secs(2)));
        assert!(p.run_next(Duration::from_secs(2)));
        assert_eq!(*order.borrow(), vec!["a", "b"]);
        assert!(!p.run_next(Duration::from_millis(50)));
    }

    // A go() whose work panics must not leave its job, or a guard its `then` holds, in `jobs`.
    #[test]
    fn go_drops_the_job_when_work_panics() {
        struct Guard(Rc<Cell<bool>>);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.0.set(true);
            }
        }
        let p = Pane::new(Client::closed_client());
        let dropped = Rc::new(Cell::new(false));
        let ran = Rc::new(Cell::new(false));
        let guard = Guard(Rc::clone(&dropped));
        let ran2 = Rc::clone(&ran);
        p.go(
            || -> u32 { panic!("work panics") },
            move |_| {
                let _g = guard;
                ran2.set(true);
            },
        );
        assert!(p.run_next(Duration::from_secs(5)), "the panicked work never reported back");
        assert!(p.0.jobs.borrow().is_empty());
        assert!(dropped.get(), "the job's guard was not dropped");
        assert!(!ran.get(), "then ran after its work panicked");
        // The pane keeps serving other jobs.
        let ok = Rc::new(Cell::new(false));
        let ok2 = Rc::clone(&ok);
        p.go(|| 1u32, move |r| ok2.set(r == 1));
        assert!(p.run_next(Duration::from_secs(5)));
        assert!(ok.get());
    }

    // exec.CommandContext refuses a `defaults` found through a relative PATH entry (Go 1.27:
    // PATH=":/usr/bin" or ".:/usr/bin" keeps 375ms/90ms and never runs ./defaults).
    #[test]
    fn defaults_read_refuses_a_relative_path_entry() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("jaca-defaults-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("defaults");
        std::fs::write(&fake, "#!/bin/sh\necho 2\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let wait = (Duration::from_secs(5), Duration::from_secs(1));
        let abs = dir.as_os_str().as_encoded_bytes().to_vec();
        assert_eq!(defaults_read_in(&abs, "KeyRepeat", wait.0, wait.1).as_deref(), Some("2\n"));
        // A relative entry that holds the program is refused before anything runs.
        let rel = pathdiff_to_cwd(&dir);
        assert_eq!(defaults_read_in(rel.as_bytes(), "KeyRepeat", wait.0, wait.1), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// pathdiff_to_cwd is dir as a path relative to the current directory.
    fn pathdiff_to_cwd(dir: &std::path::Path) -> String {
        let cwd = std::env::current_dir().unwrap();
        let ups = cwd.components().count().saturating_sub(1);
        let mut rel = "../".repeat(ups);
        rel.push_str(dir.to_string_lossy().trim_start_matches('/'));
        rel
    }

    #[test]
    fn list_helpers_match_go() {
        for &(i, n, want) in CLAMPS {
            assert_eq!(clamp_index(i, n), want, "clamp_index({i}, {n})");
        }
        let mut follow = FOLLOW.iter();
        for start in -1..=5 {
            for selected in -1..=9 {
                for room in [-1, 0, 1, 3, 5] {
                    for n in [0, 3, 8, 12] {
                        assert_eq!(
                            Some(&follow_window(start, selected, room, n)),
                            follow.next(),
                            "follow_window({start}, {selected}, {room}, {n})"
                        );
                    }
                }
            }
        }
        assert_eq!(follow.next(), None);
        for &(selected, room, want) in LIST_WINDOWS {
            assert_eq!(list_window(selected, room), want, "list_window({selected}, {room})");
        }
        assert_eq!([row_marker(false), row_marker(true)], MARKERS);
        for &(content, selected, w, want) in LIST_ROWS {
            assert_eq!(list_row(content, selected, w), want, "list_row({content:?}, {selected}, {w})");
        }
        for &(title, w, want) in BORDERS {
            assert_eq!(titled_border(title, w), want, "titled_border({title:?}, {w})");
        }
        for &(s, w, want) in TAILS {
            assert_eq!(tail_cells(s, w), want, "tail_cells({s:?}, {w})");
        }
    }

    #[test]
    fn keys_match_go() {
        for &(k, want) in KEYS {
            let got = [
                is_enter(k),
                is_esc(k),
                is_shift_enter(k),
                is_arrow_up(k),
                is_arrow_down(k),
                is_page_up(k),
                is_shift_page_down(k),
                is_page_down(k),
            ];
            assert_eq!(got, want, "{k:?}");
        }
    }

    /// TeardownLog is the order the teardown steps ran in, also appended to a file when one is
    /// set (a child process reports through it).
    #[derive(Clone, Default)]
    struct TeardownLog(Arc<Mutex<Vec<String>>>, Option<std::path::PathBuf>);

    impl TeardownLog {
        fn note(&self, step: &str) {
            lock(&self.0).push(step.to_string());
            if let Some(path) = &self.1 {
                use std::io::Write;
                let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
                let _ = writeln!(f, "{step}");
            }
        }
    }

    /// LeaveRecorder is a screen that notes its leave.
    struct LeaveRecorder(TeardownLog);

    impl Screen for LeaveRecorder {
        fn handle_event(&mut self, _ev: Event) {}
        fn handle_key(&mut self, _k: &[u8]) -> bool {
            false
        }
        fn draw(&mut self) {}
        fn leave(&mut self, wait: bool) {
            self.0.note(&format!("leave({wait})"));
        }
    }

    fn teardown_with_log(log: &TeardownLog) -> Teardown {
        let p = Pane::new(Client::closed_client());
        p.set_screen(Rc::new(RefCell::new(LeaveRecorder(log.clone()))));
        let restore_log = log.clone();
        let restore: Restore = Arc::new(move || restore_log.note("restore"));
        Teardown { p, restore }
    }

    #[test]
    fn teardown_restores_then_leaves() {
        let log = TeardownLog::default();
        let t = teardown_with_log(&log);
        let p = t.p.clone();
        drop(t);
        assert_eq!(*lock(&log.0), ["restore", "leave(true)"]);
        assert!(p.0.done.load(Ordering::SeqCst));
    }

    /// A panic on the loop still restores the terminal and leaves the screen, then exits 2, as
    /// Go's defers run before its panic exit. The panic runs in a child copy of this test binary.
    #[test]
    fn teardown_runs_while_a_panic_unwinds() {
        const CHILD: &str = "JACA_TEARDOWN_PANIC_LOG";
        if let Ok(path) = std::env::var(CHILD) {
            let _guard = teardown_with_log(&TeardownLog(Arc::default(), Some(path.into())));
            panic!("boom");
        }
        let path = std::env::temp_dir().join(format!("jaca-teardown-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "ui::tests::teardown_runs_while_a_panic_unwinds", "--test-threads=1"])
            .env(CHILD, &path)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(std::fs::read_to_string(&path).unwrap_or_default(), "restore\nleave(true)\n");
        let _ = std::fs::remove_file(&path);
    }

    fn timing(delay: u64, interval: u64) -> RepeatTiming {
        RepeatTiming { delay: Duration::from_millis(delay), interval: Duration::from_millis(interval) }
    }

    #[test]
    fn repeat_timing_matches_go() {
        for &(delay, interval, since, want) in DUES {
            assert_eq!(
                timing(delay, interval).due(Duration::from_millis(since)),
                want,
                "{delay}/{interval} due({since})"
            );
        }
        for &(delay, interval, want) in WAITS {
            assert_eq!(timing(delay, interval).wait(), Duration::from_nanos(want), "{delay}/{interval} wait");
        }
        for &(interval, want, due) in WAITS_NS {
            let t = RepeatTiming { delay: Duration::from_secs(1), interval: Duration::from_nanos(interval) };
            assert_eq!(t.wait(), Duration::from_nanos(want), "wait with an interval of {interval}ns");
            assert_eq!(t.due(Duration::from_nanos(interval * 4 / 3)), due, "due at 4/3 of {interval}ns");
        }
    }

    /// GuardEv is one thing that happens to a PressGuard, at a time in ms.
    #[derive(Debug, Clone, Copy)]
    enum GuardEv {
        Key(&'static str, i64),
        Drop(i64),
        Advance(i64),
    }

    type Timer = (GoTime, u64, Box<dyn FnOnce(&mut Owner)>);

    /// Clock is a test clock: after queues timers, advance runs the due ones with the owner.
    struct Clock {
        now: Cell<GoTime>,
        seq: Cell<u64>,
        timers: RefCell<Vec<Timer>>,
    }

    impl Clock {
        fn advance(&self, owner: &mut Owner, to: GoTime) {
            loop {
                let next = {
                    let timers = self.timers.borrow();
                    let mut best: Option<usize> = None;
                    for (i, t) in timers.iter().enumerate() {
                        if t.0 > to {
                            continue;
                        }
                        if best.is_none_or(|b| (t.0, t.1) < (timers[b].0, timers[b].1)) {
                            best = Some(i);
                        }
                    }
                    best
                };
                let Some(i) = next else { break };
                let (at, _, f) = self.timers.borrow_mut().remove(i);
                if at > self.now.get() {
                    self.now.set(at);
                }
                f(owner);
            }
            if to > self.now.get() {
                self.now.set(to);
            }
        }
    }

    struct Owner {
        guard: PressGuard<Owner>,
        log: Vec<String>,
    }

    fn base() -> GoTime {
        chrono::FixedOffset::east_opt(0).unwrap().with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
    }

    fn at_ms(ms: i64) -> GoTime {
        base() + chrono::TimeDelta::milliseconds(ms)
    }

    fn ms_of(t: GoTime) -> i64 {
        sub_time(&t, &base()).num_milliseconds()
    }

    #[test]
    fn press_guard_matches_go() {
        let saved = key_repeat();
        for &(name, delay, interval, evs, want) in GUARD_SCRIPTS {
            set_key_repeat(timing(delay, interval));
            let clock = Rc::new(Clock {
                now: Cell::new(base()),
                seq: Cell::new(0),
                timers: RefCell::new(Vec::new()),
            });
            let after = {
                let clock = Rc::clone(&clock);
                move |d: Duration, f: Box<dyn FnOnce(&mut Owner)>| {
                    clock.seq.set(clock.seq.get() + 1);
                    clock.timers.borrow_mut().push((add_duration(clock.now.get(), d), clock.seq.get(), f));
                }
            };
            let guard: GuardOf<Owner> = |o: &mut Owner| &mut o.guard;
            let mut owner = Owner { guard: PressGuard::default(), log: Vec::new() };
            for ev in evs {
                match *ev {
                    GuardEv::Key(k, ms) => {
                        clock.advance(&mut owner, at_ms(ms));
                        clock.now.set(at_ms(ms)); // a clock that went back is taken as it is
                        PressGuard::note(&mut owner, guard, k.as_bytes(), clock.now.get());
                        let c = Rc::clone(&clock);
                        PressGuard::press(&mut owner, guard, &after, move |o: &mut Owner| {
                            let now = c.now.get();
                            let line = format!("{k:?}@{}/{}", ms_of(now), ms_of(o.guard.pressed(now)));
                            o.log.push(line);
                        });
                    }
                    GuardEv::Drop(ms) => {
                        clock.advance(&mut owner, at_ms(ms));
                        owner.guard.drop();
                    }
                    GuardEv::Advance(ms) => clock.advance(&mut owner, at_ms(ms)),
                }
            }
            assert_eq!(owner.log, want, "{name}");
        }
        set_key_repeat(saved);
    }

    /// InputOp is one step of a text field script.
    #[derive(Debug, Clone, Copy)]
    enum InputOp {
        Key(&'static [u8]),
        Set(&'static str),
        Render(&'static str, bool, i64, &'static str),
    }

    #[derive(Debug, Clone, PartialEq)]
    struct InputStep {
        ret: bool,
        text: &'static str,
        pos: i64,
        out: &'static str,
    }

    #[test]
    fn text_input_scripts_match_go() {
        for &(name, steps) in INPUT_SCRIPTS {
            let mut t = TextInput::default();
            for (i, (op, want)) in steps.iter().enumerate() {
                let (mut ret, mut out) = (false, String::new());
                match *op {
                    InputOp::Key(k) => ret = t.handle(k),
                    InputOp::Set(s) => t.set(s),
                    InputOp::Render(placeholder, focused, w, style) => {
                        out = render_field(&t, placeholder, focused, w, style)
                    }
                }
                let got = (ret, t.string(), t.pos, out);
                let want = (want.ret, want.text.to_string(), want.pos, want.out.to_string());
                assert_eq!(got, want, "{name}: step {i}, {op:?}");
            }
        }
    }

    #[test]
    fn render_field_matches_go() {
        for &(text, pos, focused, w, style, want) in FIELDS {
            let t = TextInput { text: text.chars().collect(), pos };
            assert_eq!(
                render_field(&t, "Filter…", focused, w, style),
                want,
                "render_field({text:?} at {pos}, focused={focused}, w={w}, style={style:?})"
            );
        }
    }

    #[test]
    fn snackbar_shows_until_it_lapses() {
        let frame: Vec<String> = (0..6).map(|i| format!("row {i}")).collect();
        let mut s = Snackbar::default();
        assert_eq!(s.over(frame.clone(), 6, 40), frame, "no notice");
        s.show(&Pane::quit_pane(), COPIED_NOTICE);
        assert_eq!(s.over(frame[..3].to_vec(), 3, 40), frame[..3].to_vec(), "no room for it");
        assert_eq!(s.over(frame.clone(), 6, 7), frame, "too narrow for it");
        let drawn = s.over(frame.clone(), 6, 40);
        for (i, row) in drawn.iter().enumerate() {
            if i == 3 {
                assert!(strip_sgr(row).contains(" Copied "), "the notice is two rows above the bar: {row:?}");
            } else {
                assert_eq!(row, &frame[i]);
            }
        }
        s.until = go_now_mono();
        assert_eq!(s.over(frame.clone(), 6, 40), frame, "lapsed");
        assert_eq!(s.text, "");
    }

    #[rustfmt::skip]
    const CLAMPS: &[(i64, i64, i64)] = &[
        (-2, -1, 0),
        (-2, 0, 0),
        (-2, 1, 0),
        (-2, 5, 0),
        (-1, -1, 0),
        (-1, 0, 0),
        (-1, 1, 0),
        (-1, 5, 0),
        (0, -1, 0),
        (0, 0, 0),
        (0, 1, 0),
        (0, 5, 0),
        (1, -1, 0),
        (1, 0, 0),
        (1, 1, 0),
        (1, 5, 1),
        (4, -1, 0),
        (4, 0, 0),
        (4, 1, 0),
        (4, 5, 4),
        (5, -1, 0),
        (5, 0, 0),
        (5, 1, 0),
        (5, 5, 4),
        (9, -1, 0),
        (9, 0, 0),
        (9, 1, 0),
        (9, 5, 4),
    ];

    #[rustfmt::skip]
    const FOLLOW: &[i64] = &[
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 2, 2, 2, 0, 2, 2, 2, 0, 2, 2, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 3, 3, 0, 2, 3, 3, 0, 2,
        3, 3, 0, 0, 1, 1, 0, 0, 0, 0, 0, 2, 4, 4, 0, 2, 4, 4, 0, 2, 4, 4, 0, 0, 2, 2, 0, 0, 0, 0,
        0, 2, 5, 5, 0, 2, 5, 5, 0, 2, 5, 5, 0, 0, 3, 3, 0, 0, 1, 1, 0, 2, 6, 6, 0, 2, 6, 6, 0, 2,
        6, 6, 0, 0, 4, 4, 0, 0, 2, 2, 0, 2, 7, 7, 0, 2, 7, 7, 0, 2, 7, 7, 0, 0, 5, 5, 0, 0, 3, 3,
        0, 2, 7, 8, 0, 2, 7, 8, 0, 2, 7, 8, 0, 0, 5, 6, 0, 0, 3, 4, 0, 2, 7, 9, 0, 2, 7, 9, 0, 2,
        7, 9, 0, 0, 5, 7, 0, 0, 3, 5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 0, 1, 1, 1, 0, 1,
        1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 2, 2, 0, 2, 2, 2, 0, 2, 2, 2, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 2, 3, 3, 0, 2, 3, 3, 0, 2, 3, 3, 0, 0, 1, 1, 0, 0, 0, 0, 0, 2, 4, 4, 0, 2, 4, 4, 0, 2,
        4, 4, 0, 0, 2, 2, 0, 0, 0, 0, 0, 2, 5, 5, 0, 2, 5, 5, 0, 2, 5, 5, 0, 0, 3, 3, 0, 0, 1, 1,
        0, 2, 6, 6, 0, 2, 6, 6, 0, 2, 6, 6, 0, 0, 4, 4, 0, 0, 2, 2, 0, 2, 7, 7, 0, 2, 7, 7, 0, 2,
        7, 7, 0, 0, 5, 5, 0, 0, 3, 3, 0, 2, 7, 8, 0, 2, 7, 8, 0, 2, 7, 8, 0, 0, 5, 6, 0, 0, 3, 4,
        0, 2, 7, 9, 0, 2, 7, 9, 0, 2, 7, 9, 0, 0, 5, 7, 0, 0, 3, 5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 2, 2, 2, 0, 2, 2, 2, 0, 2,
        2, 2, 0, 0, 1, 1, 0, 0, 1, 1, 0, 2, 3, 3, 0, 2, 3, 3, 0, 2, 3, 3, 0, 0, 1, 1, 0, 0, 1, 1,
        0, 2, 4, 4, 0, 2, 4, 4, 0, 2, 4, 4, 0, 0, 2, 2, 0, 0, 1, 1, 0, 2, 5, 5, 0, 2, 5, 5, 0, 2,
        5, 5, 0, 0, 3, 3, 0, 0, 1, 1, 0, 2, 6, 6, 0, 2, 6, 6, 0, 2, 6, 6, 0, 0, 4, 4, 0, 0, 2, 2,
        0, 2, 7, 7, 0, 2, 7, 7, 0, 2, 7, 7, 0, 0, 5, 5, 0, 0, 3, 3, 0, 2, 7, 8, 0, 2, 7, 8, 0, 2,
        7, 8, 0, 0, 5, 6, 0, 0, 3, 4, 0, 2, 7, 9, 0, 2, 7, 9, 0, 2, 7, 9, 0, 0, 5, 7, 0, 0, 3, 5,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1,
        0, 2, 2, 2, 0, 2, 2, 2, 0, 2, 2, 2, 0, 0, 2, 2, 0, 0, 2, 2, 0, 2, 3, 3, 0, 2, 3, 3, 0, 2,
        3, 3, 0, 0, 2, 2, 0, 0, 2, 2, 0, 2, 4, 4, 0, 2, 4, 4, 0, 2, 4, 4, 0, 0, 2, 2, 0, 0, 2, 2,
        0, 2, 5, 5, 0, 2, 5, 5, 0, 2, 5, 5, 0, 0, 3, 3, 0, 0, 2, 2, 0, 2, 6, 6, 0, 2, 6, 6, 0, 2,
        6, 6, 0, 0, 4, 4, 0, 0, 2, 2, 0, 2, 7, 7, 0, 2, 7, 7, 0, 2, 7, 7, 0, 0, 5, 5, 0, 0, 3, 3,
        0, 2, 7, 8, 0, 2, 7, 8, 0, 2, 7, 8, 0, 0, 5, 6, 0, 0, 3, 4, 0, 2, 7, 9, 0, 2, 7, 9, 0, 2,
        7, 9, 0, 0, 5, 7, 0, 0, 3, 5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 0, 1, 1, 1, 0, 1,
        1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 2, 2, 2, 0, 2, 2, 2, 0, 2, 2, 2, 0, 0, 2, 2, 0, 0, 2, 2,
        0, 2, 3, 3, 0, 2, 3, 3, 0, 2, 3, 3, 0, 0, 3, 3, 0, 0, 3, 3, 0, 2, 4, 4, 0, 2, 4, 4, 0, 2,
        4, 4, 0, 0, 3, 3, 0, 0, 3, 3, 0, 2, 5, 5, 0, 2, 5, 5, 0, 2, 5, 5, 0, 0, 3, 3, 0, 0, 3, 3,
        0, 2, 6, 6, 0, 2, 6, 6, 0, 2, 6, 6, 0, 0, 4, 4, 0, 0, 3, 3, 0, 2, 7, 7, 0, 2, 7, 7, 0, 2,
        7, 7, 0, 0, 5, 5, 0, 0, 3, 3, 0, 2, 7, 8, 0, 2, 7, 8, 0, 2, 7, 8, 0, 0, 5, 6, 0, 0, 3, 4,
        0, 2, 7, 9, 0, 2, 7, 9, 0, 2, 7, 9, 0, 0, 5, 7, 0, 0, 3, 5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1, 0, 2, 2, 2, 0, 2, 2, 2, 0, 2,
        2, 2, 0, 0, 2, 2, 0, 0, 2, 2, 0, 2, 3, 3, 0, 2, 3, 3, 0, 2, 3, 3, 0, 0, 3, 3, 0, 0, 3, 3,
        0, 2, 4, 4, 0, 2, 4, 4, 0, 2, 4, 4, 0, 0, 4, 4, 0, 0, 3, 4, 0, 2, 5, 5, 0, 2, 5, 5, 0, 2,
        5, 5, 0, 0, 4, 4, 0, 0, 3, 4, 0, 2, 6, 6, 0, 2, 6, 6, 0, 2, 6, 6, 0, 0, 4, 4, 0, 0, 3, 4,
        0, 2, 7, 7, 0, 2, 7, 7, 0, 2, 7, 7, 0, 0, 5, 5, 0, 0, 3, 4, 0, 2, 7, 8, 0, 2, 7, 8, 0, 2,
        7, 8, 0, 0, 5, 6, 0, 0, 3, 4, 0, 2, 7, 9, 0, 2, 7, 9, 0, 2, 7, 9, 0, 0, 5, 7, 0, 0, 3, 5,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 0, 1, 1, 1, 0, 1, 1, 1, 0, 0, 1, 1, 0, 0, 1, 1,
        0, 2, 2, 2, 0, 2, 2, 2, 0, 2, 2, 2, 0, 0, 2, 2, 0, 0, 2, 2, 0, 2, 3, 3, 0, 2, 3, 3, 0, 2,
        3, 3, 0, 0, 3, 3, 0, 0, 3, 3, 0, 2, 4, 4, 0, 2, 4, 4, 0, 2, 4, 4, 0, 0, 4, 4, 0, 0, 3, 4,
        0, 2, 5, 5, 0, 2, 5, 5, 0, 2, 5, 5, 0, 0, 5, 5, 0, 0, 3, 5, 0, 2, 6, 6, 0, 2, 6, 6, 0, 2,
        6, 6, 0, 0, 5, 5, 0, 0, 3, 5, 0, 2, 7, 7, 0, 2, 7, 7, 0, 2, 7, 7, 0, 0, 5, 5, 0, 0, 3, 5,
        0, 2, 7, 8, 0, 2, 7, 8, 0, 2, 7, 8, 0, 0, 5, 6, 0, 0, 3, 5, 0, 2, 7, 9, 0, 2, 7, 9, 0, 2,
        7, 9, 0, 0, 5, 7, 0, 0, 3, 5,
    ];

    #[rustfmt::skip]
    const LIST_WINDOWS: &[(i64, i64, i64)] = &[
        (-1, -1, 1),
        (-1, 0, 0),
        (-1, 1, 0),
        (-1, 3, 0),
        (0, -1, 2),
        (0, 0, 1),
        (0, 1, 0),
        (0, 3, 0),
        (2, -1, 4),
        (2, 0, 3),
        (2, 1, 2),
        (2, 3, 0),
        (3, -1, 5),
        (3, 0, 4),
        (3, 1, 3),
        (3, 3, 1),
        (4, -1, 6),
        (4, 0, 5),
        (4, 1, 4),
        (4, 3, 2),
        (10, -1, 12),
        (10, 0, 11),
        (10, 1, 10),
        (10, 3, 8),
    ];

    #[rustfmt::skip]
    const MARKERS: [&str; 2] = ["  ", "\u{1b}[7m \u{1b}[0m "];

    #[rustfmt::skip]
    const LIST_ROWS: &[(&str, bool, i64, &str)] = &[
        ("", false, -1, "  "),
        ("", false, 0, "  "),
        ("", false, 1, "  "),
        ("", false, 2, "  "),
        ("", false, 3, "  "),
        ("", false, 6, "  "),
        ("", false, 12, "  "),
        ("", false, 40, "  "),
        ("", true, -1, "\u{1b}[7m\u{1b}[1m\u{1b}[0m"),
        ("", true, 0, "\u{1b}[7m\u{1b}[1m\u{1b}[0m"),
        ("", true, 1, "\u{1b}[7m\u{1b}[1m\u{2026}\u{1b}[0m"),
        ("", true, 2, "\u{1b}[7m\u{1b}[1m  \u{1b}[0m"),
        ("", true, 3, "\u{1b}[7m\u{1b}[1m   \u{1b}[0m"),
        ("", true, 6, "\u{1b}[7m\u{1b}[1m      \u{1b}[0m"),
        ("", true, 12, "\u{1b}[7m\u{1b}[1m            \u{1b}[0m"),
        ("", true, 40, "\u{1b}[7m\u{1b}[1m                                        \u{1b}[0m"),
        ("plain", false, -1, "  plain"),
        ("plain", false, 0, "  plain"),
        ("plain", false, 1, "  plain"),
        ("plain", false, 2, "  plain"),
        ("plain", false, 3, "  plain"),
        ("plain", false, 6, "  plain"),
        ("plain", false, 12, "  plain"),
        ("plain", false, 40, "  plain"),
        ("plain", true, -1, "\u{1b}[7m\u{1b}[1m\u{1b}[0m"),
        ("plain", true, 0, "\u{1b}[7m\u{1b}[1m\u{1b}[0m"),
        ("plain", true, 1, "\u{1b}[7m\u{1b}[1m\u{2026}\u{1b}[0m"),
        ("plain", true, 2, "\u{1b}[7m\u{1b}[1m \u{2026}\u{1b}[0m"),
        ("plain", true, 3, "\u{1b}[7m\u{1b}[1m  \u{2026}\u{1b}[0m"),
        ("plain", true, 6, "\u{1b}[7m\u{1b}[1m  pla\u{2026}\u{1b}[0m"),
        ("plain", true, 12, "\u{1b}[7m\u{1b}[1m  plain     \u{1b}[0m"),
        ("plain", true, 40, "\u{1b}[7m\u{1b}[1m  plain                                 \u{1b}[0m"),
        ("\u{1b}[31mred\u{1b}[0m text", false, -1, "  \u{1b}[31mred\u{1b}[0m text"),
        ("\u{1b}[31mred\u{1b}[0m text", false, 0, "  \u{1b}[31mred\u{1b}[0m text"),
        ("\u{1b}[31mred\u{1b}[0m text", false, 1, "  \u{1b}[31mred\u{1b}[0m text"),
        ("\u{1b}[31mred\u{1b}[0m text", false, 2, "  \u{1b}[31mred\u{1b}[0m text"),
        ("\u{1b}[31mred\u{1b}[0m text", false, 3, "  \u{1b}[31mred\u{1b}[0m text"),
        ("\u{1b}[31mred\u{1b}[0m text", false, 6, "  \u{1b}[31mred\u{1b}[0m text"),
        ("\u{1b}[31mred\u{1b}[0m text", false, 12, "  \u{1b}[31mred\u{1b}[0m text"),
        ("\u{1b}[31mred\u{1b}[0m text", false, 40, "  \u{1b}[31mred\u{1b}[0m text"),
        ("\u{1b}[31mred\u{1b}[0m text", true, -1, "\u{1b}[7m\u{1b}[1m\u{1b}[0m"),
        ("\u{1b}[31mred\u{1b}[0m text", true, 0, "\u{1b}[7m\u{1b}[1m\u{1b}[0m"),
        ("\u{1b}[31mred\u{1b}[0m text", true, 1, "\u{1b}[7m\u{1b}[1m\u{2026}\u{1b}[0m"),
        ("\u{1b}[31mred\u{1b}[0m text", true, 2, "\u{1b}[7m\u{1b}[1m \u{2026}\u{1b}[0m"),
        ("\u{1b}[31mred\u{1b}[0m text", true, 3, "\u{1b}[7m\u{1b}[1m  \u{2026}\u{1b}[0m"),
        ("\u{1b}[31mred\u{1b}[0m text", true, 6, "\u{1b}[7m\u{1b}[1m  red\u{2026}\u{1b}[0m"),
        ("\u{1b}[31mred\u{1b}[0m text", true, 12, "\u{1b}[7m\u{1b}[1m  red text  \u{1b}[0m"),
        ("\u{1b}[31mred\u{1b}[0m text", true, 40, "\u{1b}[7m\u{1b}[1m  red text                              \u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", false, -1, "  \u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", false, 0, "  \u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", false, 1, "  \u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", false, 2, "  \u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", false, 3, "  \u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", false, 6, "  \u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", false, 12, "  \u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", false, 40, "  \u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", true, -1, "\u{1b}[7m\u{1b}[1m\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", true, 0, "\u{1b}[7m\u{1b}[1m\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", true, 1, "\u{1b}[7m\u{1b}[1m\u{2026}\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", true, 2, "\u{1b}[7m\u{1b}[1m \u{2026}\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", true, 3, "\u{1b}[7m\u{1b}[1m  \u{2026}\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", true, 6, "\u{1b}[7m\u{1b}[1m  \u{65e5}\u{2026} \u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", true, 12, "\u{1b}[7m\u{1b}[1m  \u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{2026} \u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", true, 40, "\u{1b}[7m\u{1b}[1m  \u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}                        \u{1b}[0m"),
        ("a very long row that will not fit", false, -1, "  a very long row that will not fit"),
        ("a very long row that will not fit", false, 0, "  a very long row that will not fit"),
        ("a very long row that will not fit", false, 1, "  a very long row that will not fit"),
        ("a very long row that will not fit", false, 2, "  a very long row that will not fit"),
        ("a very long row that will not fit", false, 3, "  a very long row that will not fit"),
        ("a very long row that will not fit", false, 6, "  a very long row that will not fit"),
        ("a very long row that will not fit", false, 12, "  a very long row that will not fit"),
        ("a very long row that will not fit", false, 40, "  a very long row that will not fit"),
        ("a very long row that will not fit", true, -1, "\u{1b}[7m\u{1b}[1m\u{1b}[0m"),
        ("a very long row that will not fit", true, 0, "\u{1b}[7m\u{1b}[1m\u{1b}[0m"),
        ("a very long row that will not fit", true, 1, "\u{1b}[7m\u{1b}[1m\u{2026}\u{1b}[0m"),
        ("a very long row that will not fit", true, 2, "\u{1b}[7m\u{1b}[1m \u{2026}\u{1b}[0m"),
        ("a very long row that will not fit", true, 3, "\u{1b}[7m\u{1b}[1m  \u{2026}\u{1b}[0m"),
        ("a very long row that will not fit", true, 6, "\u{1b}[7m\u{1b}[1m  a v\u{2026}\u{1b}[0m"),
        ("a very long row that will not fit", true, 12, "\u{1b}[7m\u{1b}[1m  a very lo\u{2026}\u{1b}[0m"),
        ("a very long row that will not fit", true, 40, "\u{1b}[7m\u{1b}[1m  a very long row that will not fit     \u{1b}[0m"),
    ];

    #[rustfmt::skip]
    const BORDERS: &[(&str, i64, &str)] = &[
        ("", -1, "\u{256d}\u{256e}"),
        ("", 0, "\u{256d}\u{256e}"),
        ("", 1, "\u{256d}\u{256e}"),
        ("", 2, "\u{256d}\u{256e}"),
        ("", 5, "\u{256d}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("", 6, "\u{256d}\u{2500} \u{1b}[1m\u{1b}[0m \u{2500}\u{256e}"),
        ("", 8, "\u{256d}\u{2500} \u{1b}[1m\u{1b}[0m \u{2500}\u{2500}\u{2500}\u{256e}"),
        ("", 9, "\u{256d}\u{2500} \u{1b}[1m\u{1b}[0m \u{2500}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("", 10, "\u{256d}\u{2500} \u{1b}[1m\u{1b}[0m \u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("", 11, "\u{256d}\u{2500} \u{1b}[1m\u{1b}[0m \u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("", 12, "\u{256d}\u{2500} \u{1b}[1m\u{1b}[0m \u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("", 20, "\u{256d}\u{2500} \u{1b}[1m\u{1b}[0m \u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("Keys", -1, "\u{256d}\u{256e}"),
        ("Keys", 0, "\u{256d}\u{256e}"),
        ("Keys", 1, "\u{256d}\u{256e}"),
        ("Keys", 2, "\u{256d}\u{256e}"),
        ("Keys", 5, "\u{256d}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("Keys", 6, "\u{256d}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("Keys", 8, "\u{256d}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("Keys", 9, "\u{256d}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("Keys", 10, "\u{256d}\u{2500} \u{1b}[1mKeys\u{1b}[0m \u{2500}\u{256e}"),
        ("Keys", 11, "\u{256d}\u{2500} \u{1b}[1mKeys\u{1b}[0m \u{2500}\u{2500}\u{256e}"),
        ("Keys", 12, "\u{256d}\u{2500} \u{1b}[1mKeys\u{1b}[0m \u{2500}\u{2500}\u{2500}\u{256e}"),
        ("Keys", 20, "\u{256d}\u{2500} \u{1b}[1mKeys\u{1b}[0m \u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("\u{65e5}\u{672c}\u{8a9e}", -1, "\u{256d}\u{256e}"),
        ("\u{65e5}\u{672c}\u{8a9e}", 0, "\u{256d}\u{256e}"),
        ("\u{65e5}\u{672c}\u{8a9e}", 1, "\u{256d}\u{256e}"),
        ("\u{65e5}\u{672c}\u{8a9e}", 2, "\u{256d}\u{256e}"),
        ("\u{65e5}\u{672c}\u{8a9e}", 5, "\u{256d}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("\u{65e5}\u{672c}\u{8a9e}", 6, "\u{256d}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("\u{65e5}\u{672c}\u{8a9e}", 8, "\u{256d}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("\u{65e5}\u{672c}\u{8a9e}", 9, "\u{256d}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("\u{65e5}\u{672c}\u{8a9e}", 10, "\u{256d}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("\u{65e5}\u{672c}\u{8a9e}", 11, "\u{256d}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("\u{65e5}\u{672c}\u{8a9e}", 12, "\u{256d}\u{2500} \u{1b}[1m\u{65e5}\u{672c}\u{8a9e}\u{1b}[0m \u{2500}\u{256e}"),
        ("\u{65e5}\u{672c}\u{8a9e}", 20, "\u{256d}\u{2500} \u{1b}[1m\u{65e5}\u{672c}\u{8a9e}\u{1b}[0m \u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("A longer title", -1, "\u{256d}\u{256e}"),
        ("A longer title", 0, "\u{256d}\u{256e}"),
        ("A longer title", 1, "\u{256d}\u{256e}"),
        ("A longer title", 2, "\u{256d}\u{256e}"),
        ("A longer title", 5, "\u{256d}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("A longer title", 6, "\u{256d}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("A longer title", 8, "\u{256d}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("A longer title", 9, "\u{256d}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("A longer title", 10, "\u{256d}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("A longer title", 11, "\u{256d}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("A longer title", 12, "\u{256d}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}"),
        ("A longer title", 20, "\u{256d}\u{2500} \u{1b}[1mA longer title\u{1b}[0m \u{2500}\u{256e}"),
    ];

    #[rustfmt::skip]
    const TAILS: &[(&str, i64, &str)] = &[
        ("", -1, ""),
        ("", 0, ""),
        ("", 1, ""),
        ("", 2, ""),
        ("", 3, ""),
        ("", 5, ""),
        ("a", -1, ""),
        ("a", 0, ""),
        ("a", 1, "a"),
        ("a", 2, "a"),
        ("a", 3, "a"),
        ("a", 5, "a"),
        ("abc", -1, ""),
        ("abc", 0, ""),
        ("abc", 1, "c"),
        ("abc", 2, "bc"),
        ("abc", 3, "abc"),
        ("abc", 5, "abc"),
        ("hello world", -1, ""),
        ("hello world", 0, ""),
        ("hello world", 1, "d"),
        ("hello world", 2, "ld"),
        ("hello world", 3, "rld"),
        ("hello world", 5, "world"),
        ("\u{65e5}\u{672c}\u{8a9e}", -1, ""),
        ("\u{65e5}\u{672c}\u{8a9e}", 0, ""),
        ("\u{65e5}\u{672c}\u{8a9e}", 1, ""),
        ("\u{65e5}\u{672c}\u{8a9e}", 2, "\u{8a9e}"),
        ("\u{65e5}\u{672c}\u{8a9e}", 3, "\u{8a9e}"),
        ("\u{65e5}\u{672c}\u{8a9e}", 5, "\u{672c}\u{8a9e}"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", -1, ""),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 0, ""),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 1, ""),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 2, "\u{30c8}"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 3, "\u{30c8}"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 5, "\u{30b9}\u{30c8}"),
        ("e\u{301}", -1, ""),
        ("e\u{301}", 0, "\u{301}"),
        ("e\u{301}", 1, "e\u{301}"),
        ("e\u{301}", 2, "e\u{301}"),
        ("e\u{301}", 3, "e\u{301}"),
        ("e\u{301}", 5, "e\u{301}"),
        ("cafe\u{301} au lait", -1, ""),
        ("cafe\u{301} au lait", 0, ""),
        ("cafe\u{301} au lait", 1, "t"),
        ("cafe\u{301} au lait", 2, "it"),
        ("cafe\u{301} au lait", 3, "ait"),
        ("cafe\u{301} au lait", 5, " lait"),
        ("\u{1f44d}", -1, ""),
        ("\u{1f44d}", 0, ""),
        ("\u{1f44d}", 1, ""),
        ("\u{1f44d}", 2, "\u{1f44d}"),
        ("\u{1f44d}", 3, "\u{1f44d}"),
        ("\u{1f44d}", 5, "\u{1f44d}"),
        ("\u{1f44d}\u{1f3fd}", -1, ""),
        ("\u{1f44d}\u{1f3fd}", 0, ""),
        ("\u{1f44d}\u{1f3fd}", 1, ""),
        ("\u{1f44d}\u{1f3fd}", 2, "\u{1f3fd}"),
        ("\u{1f44d}\u{1f3fd}", 3, "\u{1f3fd}"),
        ("\u{1f44d}\u{1f3fd}", 5, "\u{1f44d}\u{1f3fd}"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", -1, ""),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", 0, ""),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", 1, ""),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", 2, "\u{200d}\u{1f467}"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", 3, "\u{200d}\u{1f467}"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", 5, "\u{200d}\u{1f469}\u{200d}\u{1f467}"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", -1, ""),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 0, ""),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 1, "x"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 2, "x"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 3, "\u{200d}\u{1f467}x"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 5, "\u{200d}\u{1f469}\u{200d}\u{1f467}x"),
        ("\u{2764}\u{fe0f}", -1, ""),
        ("\u{2764}\u{fe0f}", 0, "\u{fe0f}"),
        ("\u{2764}\u{fe0f}", 1, "\u{fe0f}"),
        ("\u{2764}\u{fe0f}", 2, "\u{2764}\u{fe0f}"),
        ("\u{2764}\u{fe0f}", 3, "\u{2764}\u{fe0f}"),
        ("\u{2764}\u{fe0f}", 5, "\u{2764}\u{fe0f}"),
        ("\u{2764}", -1, ""),
        ("\u{2764}", 0, ""),
        ("\u{2764}", 1, "\u{2764}"),
        ("\u{2764}", 2, "\u{2764}"),
        ("\u{2764}", 3, "\u{2764}"),
        ("\u{2764}", 5, "\u{2764}"),
        ("\u{2714}\u{fe0f} done", -1, ""),
        ("\u{2714}\u{fe0f} done", 0, ""),
        ("\u{2714}\u{fe0f} done", 1, "e"),
        ("\u{2714}\u{fe0f} done", 2, "ne"),
        ("\u{2714}\u{fe0f} done", 3, "one"),
        ("\u{2714}\u{fe0f} done", 5, "\u{fe0f} done"),
        ("1\u{fe0f}\u{20e3}", -1, ""),
        ("1\u{fe0f}\u{20e3}", 0, "\u{fe0f}\u{20e3}"),
        ("1\u{fe0f}\u{20e3}", 1, "\u{fe0f}\u{20e3}"),
        ("1\u{fe0f}\u{20e3}", 2, "1\u{fe0f}\u{20e3}"),
        ("1\u{fe0f}\u{20e3}", 3, "1\u{fe0f}\u{20e3}"),
        ("1\u{fe0f}\u{20e3}", 5, "1\u{fe0f}\u{20e3}"),
        ("a\u{200b}b", -1, ""),
        ("a\u{200b}b", 0, ""),
        ("a\u{200b}b", 1, "\u{200b}b"),
        ("a\u{200b}b", 2, "a\u{200b}b"),
        ("a\u{200b}b", 3, "a\u{200b}b"),
        ("a\u{200b}b", 5, "a\u{200b}b"),
        ("\u{2600}\u{fe0e}", -1, ""),
        ("\u{2600}\u{fe0e}", 0, "\u{fe0e}"),
        ("\u{2600}\u{fe0e}", 1, "\u{2600}\u{fe0e}"),
        ("\u{2600}\u{fe0e}", 2, "\u{2600}\u{fe0e}"),
        ("\u{2600}\u{fe0e}", 3, "\u{2600}\u{fe0e}"),
        ("\u{2600}\u{fe0e}", 5, "\u{2600}\u{fe0e}"),
        ("\u{231a}", -1, ""),
        ("\u{231a}", 0, ""),
        ("\u{231a}", 1, ""),
        ("\u{231a}", 2, "\u{231a}"),
        ("\u{231a}", 3, "\u{231a}"),
        ("\u{231a}", 5, "\u{231a}"),
        ("\u{231a}\u{fe0f}", -1, ""),
        ("\u{231a}\u{fe0f}", 0, "\u{fe0f}"),
        ("\u{231a}\u{fe0f}", 1, "\u{fe0f}"),
        ("\u{231a}\u{fe0f}", 2, "\u{231a}\u{fe0f}"),
        ("\u{231a}\u{fe0f}", 3, "\u{231a}\u{fe0f}"),
        ("\u{231a}\u{fe0f}", 5, "\u{231a}\u{fe0f}"),
        ("\u{2713} \u{2717} \u{2605} \u{276f} \u{279c}", -1, ""),
        ("\u{2713} \u{2717} \u{2605} \u{276f} \u{279c}", 0, ""),
        ("\u{2713} \u{2717} \u{2605} \u{276f} \u{279c}", 1, "\u{279c}"),
        ("\u{2713} \u{2717} \u{2605} \u{276f} \u{279c}", 2, " \u{279c}"),
        ("\u{2713} \u{2717} \u{2605} \u{276f} \u{279c}", 3, "\u{276f} \u{279c}"),
        ("\u{2713} \u{2717} \u{2605} \u{276f} \u{279c}", 5, "\u{2605} \u{276f} \u{279c}"),
        ("\u{ff71}\u{ff72}\u{ff73}", -1, ""),
        ("\u{ff71}\u{ff72}\u{ff73}", 0, ""),
        ("\u{ff71}\u{ff72}\u{ff73}", 1, "\u{ff73}"),
        ("\u{ff71}\u{ff72}\u{ff73}", 2, "\u{ff72}\u{ff73}"),
        ("\u{ff71}\u{ff72}\u{ff73}", 3, "\u{ff71}\u{ff72}\u{ff73}"),
        ("\u{ff71}\u{ff72}\u{ff73}", 5, "\u{ff71}\u{ff72}\u{ff73}"),
        ("\u{ff21}\u{ff22}\u{ff23}", -1, ""),
        ("\u{ff21}\u{ff22}\u{ff23}", 0, ""),
        ("\u{ff21}\u{ff22}\u{ff23}", 1, ""),
        ("\u{ff21}\u{ff22}\u{ff23}", 2, "\u{ff23}"),
        ("\u{ff21}\u{ff22}\u{ff23}", 3, "\u{ff23}"),
        ("\u{ff21}\u{ff22}\u{ff23}", 5, "\u{ff22}\u{ff23}"),
        ("\u{d55c}\u{ad6d}\u{c5b4}", -1, ""),
        ("\u{d55c}\u{ad6d}\u{c5b4}", 0, ""),
        ("\u{d55c}\u{ad6d}\u{c5b4}", 1, ""),
        ("\u{d55c}\u{ad6d}\u{c5b4}", 2, "\u{c5b4}"),
        ("\u{d55c}\u{ad6d}\u{c5b4}", 3, "\u{c5b4}"),
        ("\u{d55c}\u{ad6d}\u{c5b4}", 5, "\u{ad6d}\u{c5b4}"),
        ("\u{2026}", -1, ""),
        ("\u{2026}", 0, ""),
        ("\u{2026}", 1, "\u{2026}"),
        ("\u{2026}", 2, "\u{2026}"),
        ("\u{2026}", 3, "\u{2026}"),
        ("\u{2026}", 5, "\u{2026}"),
        ("a\u{9}b", -1, ""),
        ("a\u{9}b", 0, ""),
        ("a\u{9}b", 1, "b"),
        ("a\u{9}b", 2, "\u{9}b"),
        ("a\u{9}b", 3, "a\u{9}b"),
        ("a\u{9}b", 5, "a\u{9}b"),
        ("x\u{1}y", -1, ""),
        ("x\u{1}y", 0, ""),
        ("x\u{1}y", 1, "y"),
        ("x\u{1}y", 2, "\u{1}y"),
        ("x\u{1}y", 3, "x\u{1}y"),
        ("x\u{1}y", 5, "x\u{1}y"),
        ("mixed \u{65e5}\u{672c} text \u{1f44d} end", -1, ""),
        ("mixed \u{65e5}\u{672c} text \u{1f44d} end", 0, ""),
        ("mixed \u{65e5}\u{672c} text \u{1f44d} end", 1, "d"),
        ("mixed \u{65e5}\u{672c} text \u{1f44d} end", 2, "nd"),
        ("mixed \u{65e5}\u{672c} text \u{1f44d} end", 3, "end"),
        ("mixed \u{65e5}\u{672c} text \u{1f44d} end", 5, " end"),
        ("\u{fe0f}", -1, ""),
        ("\u{fe0f}", 0, "\u{fe0f}"),
        ("\u{fe0f}", 1, "\u{fe0f}"),
        ("\u{fe0f}", 2, "\u{fe0f}"),
        ("\u{fe0f}", 3, "\u{fe0f}"),
        ("\u{fe0f}", 5, "\u{fe0f}"),
        ("a\u{fe0f}", -1, ""),
        ("a\u{fe0f}", 0, "\u{fe0f}"),
        ("a\u{fe0f}", 1, "\u{fe0f}"),
        ("a\u{fe0f}", 2, "a\u{fe0f}"),
        ("a\u{fe0f}", 3, "a\u{fe0f}"),
        ("a\u{fe0f}", 5, "a\u{fe0f}"),
        ("\u{65e5}\u{fe0f}", -1, ""),
        ("\u{65e5}\u{fe0f}", 0, "\u{fe0f}"),
        ("\u{65e5}\u{fe0f}", 1, "\u{fe0f}"),
        ("\u{65e5}\u{fe0f}", 2, "\u{65e5}\u{fe0f}"),
        ("\u{65e5}\u{fe0f}", 3, "\u{65e5}\u{fe0f}"),
        ("\u{65e5}\u{fe0f}", 5, "\u{65e5}\u{fe0f}"),
        ("\u{301}start", -1, ""),
        ("\u{301}start", 0, ""),
        ("\u{301}start", 1, "t"),
        ("\u{301}start", 2, "rt"),
        ("\u{301}start", 3, "art"),
        ("\u{301}start", 5, "\u{301}start"),
        ("\u{1f004}\u{1f0cf}\u{1f18e}\u{1f191}", -1, ""),
        ("\u{1f004}\u{1f0cf}\u{1f18e}\u{1f191}", 0, ""),
        ("\u{1f004}\u{1f0cf}\u{1f18e}\u{1f191}", 1, ""),
        ("\u{1f004}\u{1f0cf}\u{1f18e}\u{1f191}", 2, "\u{1f191}"),
        ("\u{1f004}\u{1f0cf}\u{1f18e}\u{1f191}", 3, "\u{1f191}"),
        ("\u{1f004}\u{1f0cf}\u{1f18e}\u{1f191}", 5, "\u{1f18e}\u{1f191}"),
        ("\u{20000}\u{20001}", -1, ""),
        ("\u{20000}\u{20001}", 0, ""),
        ("\u{20000}\u{20001}", 1, ""),
        ("\u{20000}\u{20001}", 2, "\u{20001}"),
        ("\u{20000}\u{20001}", 3, "\u{20001}"),
        ("\u{20000}\u{20001}", 5, "\u{20000}\u{20001}"),
        ("abc\u{65e5}", -1, ""),
        ("abc\u{65e5}", 0, ""),
        ("abc\u{65e5}", 1, ""),
        ("abc\u{65e5}", 2, "\u{65e5}"),
        ("abc\u{65e5}", 3, "c\u{65e5}"),
        ("abc\u{65e5}", 5, "abc\u{65e5}"),
    ];

    #[rustfmt::skip]
    const KEYS: &[(&[u8], [bool; 8])] = &[
        (b"\x0d", [true, false, false, false, false, false, false, false]),
        (b"\x0a", [true, false, false, false, false, false, false, false]),
        (b"\x0d\x0a", [false, false, false, false, false, false, false, false]),
        (b"\x1b", [false, true, false, false, false, false, false, false]),
        (b"\x1b\x1b", [false, false, false, false, false, false, false, false]),
        (b"\x1b[27;2;13~", [false, false, true, false, false, false, false, false]),
        (b"\x1b[13;2u", [false, false, true, false, false, false, false, false]),
        (b"\x1b[13;5u", [false, false, false, false, false, false, false, false]),
        (b"\x1b[A", [false, false, false, true, false, false, false, false]),
        (b"\x1b[B", [false, false, false, false, true, false, false, false]),
        (b"\x1b[1;2A", [false, false, false, false, false, false, false, false]),
        (b"\x1bOA", [false, false, false, false, false, false, false, false]),
        (b"k", [false, false, false, false, false, false, false, false]),
        (b"j", [false, false, false, false, false, false, false, false]),
        (b"\x1b[5~", [false, false, false, false, false, true, false, false]),
        (b"\x1b[5;2~", [false, false, false, false, false, false, false, false]),
        (b"\x1b[6~", [false, false, false, false, false, false, false, true]),
        (b"\x1b[6;2~", [false, false, false, false, false, false, true, false]),
        (b"\x1b[6;5~", [false, false, false, false, false, false, false, false]),
        (b"\x1b[6", [false, false, false, false, false, false, false, false]),
        (b"\x1b[5", [false, false, false, false, false, false, false, false]),
        (b"", [false, false, false, false, false, false, false, false]),
    ];

    #[rustfmt::skip]
    const DUES: &[(u64, u64, u64, bool)] = &[
        (375, 90, 0, true),
        (375, 90, 59, true),
        (375, 90, 60, true),
        (375, 90, 100, true),
        (375, 90, 119, true),
        (375, 90, 120, true),
        (375, 90, 121, true),
        (375, 90, 133, true),
        (375, 90, 134, true),
        (375, 90, 149, true),
        (375, 90, 150, false),
        (375, 90, 151, false),
        (375, 90, 200, false),
        (375, 90, 266, false),
        (375, 90, 267, false),
        (375, 90, 300, false),
        (375, 90, 334, false),
        (375, 90, 335, true),
        (375, 90, 400, true),
        (375, 90, 435, true),
        (375, 90, 436, false),
        (375, 90, 460, false),
        (375, 90, 461, false),
        (375, 90, 560, false),
        (375, 90, 561, false),
        (375, 90, 990, false),
        (375, 90, 1060, false),
        (375, 90, 1061, false),
        (375, 90, 2900, false),
        (375, 90, 3000, false),
        (375, 90, 3333, false),
        (225, 30, 0, true),
        (225, 30, 59, true),
        (225, 30, 60, true),
        (225, 30, 100, true),
        (225, 30, 119, true),
        (225, 30, 120, true),
        (225, 30, 121, true),
        (225, 30, 133, true),
        (225, 30, 134, true),
        (225, 30, 149, true),
        (225, 30, 150, false),
        (225, 30, 151, false),
        (225, 30, 200, true),
        (225, 30, 266, true),
        (225, 30, 267, true),
        (225, 30, 300, false),
        (225, 30, 334, false),
        (225, 30, 335, false),
        (225, 30, 400, false),
        (225, 30, 435, false),
        (225, 30, 436, false),
        (225, 30, 460, false),
        (225, 30, 461, false),
        (225, 30, 560, false),
        (225, 30, 561, false),
        (225, 30, 990, false),
        (225, 30, 1060, false),
        (225, 30, 1061, false),
        (225, 30, 2900, false),
        (225, 30, 3000, false),
        (225, 30, 3333, false),
        (500, 200, 0, true),
        (500, 200, 59, true),
        (500, 200, 60, true),
        (500, 200, 100, true),
        (500, 200, 119, true),
        (500, 200, 120, true),
        (500, 200, 121, true),
        (500, 200, 133, true),
        (500, 200, 134, true),
        (500, 200, 149, true),
        (500, 200, 150, true),
        (500, 200, 151, true),
        (500, 200, 200, true),
        (500, 200, 266, true),
        (500, 200, 267, false),
        (500, 200, 300, false),
        (500, 200, 334, false),
        (500, 200, 335, false),
        (500, 200, 400, false),
        (500, 200, 435, false),
        (500, 200, 436, false),
        (500, 200, 460, true),
        (500, 200, 461, true),
        (500, 200, 560, true),
        (500, 200, 561, false),
        (500, 200, 990, false),
        (500, 200, 1060, false),
        (500, 200, 1061, false),
        (500, 200, 2900, false),
        (500, 200, 3000, false),
        (500, 200, 3333, false),
        (30, 15, 0, true),
        (30, 15, 59, true),
        (30, 15, 60, true),
        (30, 15, 100, true),
        (30, 15, 119, true),
        (30, 15, 120, true),
        (30, 15, 121, true),
        (30, 15, 133, true),
        (30, 15, 134, true),
        (30, 15, 149, true),
        (30, 15, 150, false),
        (30, 15, 151, false),
        (30, 15, 200, false),
        (30, 15, 266, false),
        (30, 15, 267, false),
        (30, 15, 300, false),
        (30, 15, 334, false),
        (30, 15, 335, false),
        (30, 15, 400, false),
        (30, 15, 435, false),
        (30, 15, 436, false),
        (30, 15, 460, false),
        (30, 15, 461, false),
        (30, 15, 560, false),
        (30, 15, 561, false),
        (30, 15, 990, false),
        (30, 15, 1060, false),
        (30, 15, 1061, false),
        (30, 15, 2900, false),
        (30, 15, 3000, false),
        (30, 15, 3333, false),
        (2000, 2500, 0, true),
        (2000, 2500, 59, true),
        (2000, 2500, 60, true),
        (2000, 2500, 100, true),
        (2000, 2500, 119, true),
        (2000, 2500, 120, true),
        (2000, 2500, 121, true),
        (2000, 2500, 133, true),
        (2000, 2500, 134, true),
        (2000, 2500, 149, true),
        (2000, 2500, 150, false),
        (2000, 2500, 151, false),
        (2000, 2500, 200, false),
        (2000, 2500, 266, false),
        (2000, 2500, 267, false),
        (2000, 2500, 300, false),
        (2000, 2500, 334, false),
        (2000, 2500, 335, false),
        (2000, 2500, 400, false),
        (2000, 2500, 435, false),
        (2000, 2500, 436, false),
        (2000, 2500, 460, false),
        (2000, 2500, 461, false),
        (2000, 2500, 560, false),
        (2000, 2500, 561, false),
        (2000, 2500, 990, false),
        (2000, 2500, 1060, false),
        (2000, 2500, 1061, false),
        (2000, 2500, 2900, true),
        (2000, 2500, 3000, true),
        (2000, 2500, 3333, true),
        (15, 15, 0, true),
        (15, 15, 59, true),
        (15, 15, 60, true),
        (15, 15, 100, true),
        (15, 15, 119, true),
        (15, 15, 120, true),
        (15, 15, 121, true),
        (15, 15, 133, true),
        (15, 15, 134, true),
        (15, 15, 149, true),
        (15, 15, 150, false),
        (15, 15, 151, false),
        (15, 15, 200, false),
        (15, 15, 266, false),
        (15, 15, 267, false),
        (15, 15, 300, false),
        (15, 15, 334, false),
        (15, 15, 335, false),
        (15, 15, 400, false),
        (15, 15, 435, false),
        (15, 15, 436, false),
        (15, 15, 460, false),
        (15, 15, 461, false),
        (15, 15, 560, false),
        (15, 15, 561, false),
        (15, 15, 990, false),
        (15, 15, 1060, false),
        (15, 15, 1061, false),
        (15, 15, 2900, false),
        (15, 15, 3000, false),
        (15, 15, 3333, false),
        (1000, 100, 0, true),
        (1000, 100, 59, true),
        (1000, 100, 60, true),
        (1000, 100, 100, true),
        (1000, 100, 119, true),
        (1000, 100, 120, true),
        (1000, 100, 121, true),
        (1000, 100, 133, true),
        (1000, 100, 134, true),
        (1000, 100, 149, true),
        (1000, 100, 150, false),
        (1000, 100, 151, false),
        (1000, 100, 200, false),
        (1000, 100, 266, false),
        (1000, 100, 267, false),
        (1000, 100, 300, false),
        (1000, 100, 334, false),
        (1000, 100, 335, false),
        (1000, 100, 400, false),
        (1000, 100, 435, false),
        (1000, 100, 436, false),
        (1000, 100, 460, false),
        (1000, 100, 461, false),
        (1000, 100, 560, false),
        (1000, 100, 561, false),
        (1000, 100, 990, true),
        (1000, 100, 1060, true),
        (1000, 100, 1061, false),
        (1000, 100, 2900, false),
        (1000, 100, 3000, false),
        (1000, 100, 3333, false),
    ];

    #[rustfmt::skip]
    const WAITS: &[(u64, u64, u64)] = &[
        (375, 90, 150000000),
        (225, 30, 150000000),
        (500, 200, 266666666),
        (30, 15, 150000000),
        (2000, 2500, 3000000000),
        (15, 15, 150000000),
        (1000, 100, 150000000),
    ];

    #[rustfmt::skip]
    const WAITS_NS: &[(u64, u64, bool)] = &[
        (1, 150000000, true),
        (2, 150000000, true),
        (1000000001, 1333333334, true),
        (1000000002, 1333333336, true),
        (90000001, 150000000, true),
        (2249999999, 2999999998, true),
        (2250000001, 3000000000, true),
    ];

    type GuardScript = (&'static str, u64, u64, &'static [GuardEv], &'static [&'static str]);
    #[rustfmt::skip]
    const GUARD_SCRIPTS: &[GuardScript] = &[
        (
            "held key",
            375,
            90,
            &[GuardEv::Key("\u{d}", 0), GuardEv::Key("\u{d}", 375), GuardEv::Key("\u{d}", 465), GuardEv::Key("\u{d}", 555), GuardEv::Key("\u{d}", 645), GuardEv::Advance(2000)],
            &["\"\\r\"@0/0"],
        ),
        (
            "double press",
            375,
            90,
            &[GuardEv::Key("\u{d}", 0), GuardEv::Key("\u{d}", 250), GuardEv::Advance(399), GuardEv::Advance(400), GuardEv::Advance(1000)],
            &["\"\\r\"@0/0", "\"\\r\"@400/250"],
        ),
        (
            "double press then repeat",
            375,
            90,
            &[GuardEv::Key("\u{d}", 0), GuardEv::Key("\u{d}", 250), GuardEv::Key("\u{d}", 340), GuardEv::Advance(1000)],
            &["\"\\r\"@0/0"],
        ),
        (
            "other keys",
            375,
            90,
            &[GuardEv::Key("a", 0), GuardEv::Key("b", 100), GuardEv::Key("a", 200), GuardEv::Key("a", 210), GuardEv::Advance(1000)],
            &["\"a\"@0/0", "\"b\"@100/100", "\"a\"@200/200"],
        ),
        (
            "after the arm window",
            375,
            90,
            &[GuardEv::Key("x", 0), GuardEv::Key("x", 3000), GuardEv::Key("x", 6001), GuardEv::Advance(9000)],
            &["\"x\"@0/0", "\"x\"@3000/3000", "\"x\"@6001/6001"],
        ),
        (
            "dropped",
            375,
            90,
            &[GuardEv::Key("x", 0), GuardEv::Key("x", 250), GuardEv::Drop(300), GuardEv::Advance(1000)],
            &["\"x\"@0/0"],
        ),
        (
            "another key flushes",
            375,
            90,
            &[GuardEv::Key("x", 0), GuardEv::Key("x", 250), GuardEv::Key("y", 300), GuardEv::Advance(1000)],
            &["\"x\"@0/0", "\"x\"@300/250", "\"y\"@300/300"],
        ),
        (
            "fast repeat",
            375,
            90,
            &[GuardEv::Key("x", 0), GuardEv::Key("x", 100), GuardEv::Key("x", 249), GuardEv::Advance(1000)],
            &["\"x\"@0/0"],
        ),
        (
            "slow repeat timing",
            500,
            200,
            &[GuardEv::Key("x", 0), GuardEv::Key("x", 266), GuardEv::Key("x", 533), GuardEv::Key("x", 994), GuardEv::Key("x", 1555), GuardEv::Key("x", 2116), GuardEv::Advance(5000)],
            &["\"x\"@0/0", "\"x\"@799/533", "\"x\"@1821/1555", "\"x\"@2382/2116"],
        ),
        (
            "stale timer",
            375,
            90,
            &[GuardEv::Key("x", 0), GuardEv::Key("x", 250), GuardEv::Key("x", 330), GuardEv::Advance(500), GuardEv::Key("x", 600), GuardEv::Advance(749), GuardEv::Advance(750), GuardEv::Advance(2000)],
            &["\"x\"@0/0", "\"x\"@750/600"],
        ),
        (
            "three presses",
            375,
            90,
            &[GuardEv::Key("x", 0), GuardEv::Key("x", 250), GuardEv::Key("x", 500), GuardEv::Key("x", 750), GuardEv::Advance(2000)],
            &["\"x\"@0/0", "\"x\"@400/250", "\"x\"@650/500", "\"x\"@900/750"],
        ),
        (
            "long wait",
            2000,
            2500,
            &[GuardEv::Key("x", 0), GuardEv::Key("x", 200), GuardEv::Advance(3199), GuardEv::Advance(3200), GuardEv::Advance(9000)],
            &["\"x\"@0/0", "\"x\"@3200/200"],
        ),
        (
            "clock back",
            375,
            90,
            &[GuardEv::Key("x", 1000), GuardEv::Key("x", 500), GuardEv::Key("x", 2000), GuardEv::Advance(3000)],
            &["\"x\"@1000/1000", "\"x\"@2150/2000"],
        ),
    ];

    #[rustfmt::skip]
    const INPUT_SCRIPTS: &[(&str, &[(InputOp, InputStep)])] = &[
        (
            "typing",
            &[
                (InputOp::Key(b"h"), InputStep { ret: true, text: "h", pos: 1, out: "" }),
                (InputOp::Key(b"\xc3\xa9"), InputStep { ret: true, text: "h\u{e9}", pos: 2, out: "" }),
                (InputOp::Key(b"l"), InputStep { ret: true, text: "h\u{e9}l", pos: 3, out: "" }),
                (InputOp::Key(b"l"), InputStep { ret: true, text: "h\u{e9}ll", pos: 4, out: "" }),
                (InputOp::Key(b"o"), InputStep { ret: true, text: "h\u{e9}llo", pos: 5, out: "" }),
                (InputOp::Key(b" "), InputStep { ret: true, text: "h\u{e9}llo ", pos: 6, out: "" }),
                (InputOp::Key(b"w"), InputStep { ret: true, text: "h\u{e9}llo w", pos: 7, out: "" }),
                (InputOp::Key(b"\xc3\xb6"), InputStep { ret: true, text: "h\u{e9}llo w\u{f6}", pos: 8, out: "" }),
                (InputOp::Key(b"r"), InputStep { ret: true, text: "h\u{e9}llo w\u{f6}r", pos: 9, out: "" }),
                (InputOp::Key(b"l"), InputStep { ret: true, text: "h\u{e9}llo w\u{f6}rl", pos: 10, out: "" }),
                (InputOp::Key(b"d"), InputStep { ret: true, text: "h\u{e9}llo w\u{f6}rld", pos: 11, out: "" }),
                (InputOp::Render("Filter\u{2026}", true, 8, "\u{1b}[4m"), InputStep { ret: false, text: "h\u{e9}llo w\u{f6}rld", pos: 11, out: "\u{1b}[4mo w\u{f6}rld\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m" }),
                (InputOp::Key(b"\x1b[D"), InputStep { ret: false, text: "h\u{e9}llo w\u{f6}rld", pos: 10, out: "" }),
                (InputOp::Key(b"\x1b[D"), InputStep { ret: false, text: "h\u{e9}llo w\u{f6}rld", pos: 9, out: "" }),
                (InputOp::Key(b"X"), InputStep { ret: true, text: "h\u{e9}llo w\u{f6}rXld", pos: 10, out: "" }),
                (InputOp::Render("Filter\u{2026}", true, 8, "\u{1b}[4m"), InputStep { ret: false, text: "h\u{e9}llo w\u{f6}rXld", pos: 10, out: "\u{1b}[4mlo w\u{f6}rX\u{1b}[0m\u{1b}[7ml\u{1b}[0m\u{1b}[4m\u{1b}[0m" }),
                (InputOp::Key(b"\x1bb"), InputStep { ret: false, text: "h\u{e9}llo w\u{f6}rXld", pos: 6, out: "" }),
                (InputOp::Key(b"\x1bb"), InputStep { ret: false, text: "h\u{e9}llo w\u{f6}rXld", pos: 0, out: "" }),
                (InputOp::Key(b"\x1bb"), InputStep { ret: false, text: "h\u{e9}llo w\u{f6}rXld", pos: 0, out: "" }),
                (InputOp::Key(b"\x1bf"), InputStep { ret: false, text: "h\u{e9}llo w\u{f6}rXld", pos: 5, out: "" }),
                (InputOp::Key(b"\x1b[1;5C"), InputStep { ret: false, text: "h\u{e9}llo w\u{f6}rXld", pos: 12, out: "" }),
                (InputOp::Key(b"\x1b[1;3D"), InputStep { ret: false, text: "h\u{e9}llo w\u{f6}rXld", pos: 6, out: "" }),
                (InputOp::Key(b"\x1b[H"), InputStep { ret: false, text: "h\u{e9}llo w\u{f6}rXld", pos: 0, out: "" }),
                (InputOp::Key(b"\x1b[3~"), InputStep { ret: true, text: "\u{e9}llo w\u{f6}rXld", pos: 0, out: "" }),
                (InputOp::Key(b"\x1b[F"), InputStep { ret: false, text: "\u{e9}llo w\u{f6}rXld", pos: 11, out: "" }),
                (InputOp::Key(b"\x1b[3~"), InputStep { ret: false, text: "\u{e9}llo w\u{f6}rXld", pos: 11, out: "" }),
                (InputOp::Key(b"\x7f"), InputStep { ret: true, text: "\u{e9}llo w\u{f6}rXl", pos: 10, out: "" }),
                (InputOp::Key(b"\x17"), InputStep { ret: true, text: "\u{e9}llo ", pos: 5, out: "" }),
                (InputOp::Render("Filter\u{2026}", false, 6, ""), InputStep { ret: false, text: "\u{e9}llo ", pos: 5, out: "\u{e9}llo  \u{1b}[0m" }),
                (InputOp::Key(b"\x1b\x7f"), InputStep { ret: true, text: "", pos: 0, out: "" }),
                (InputOp::Key(b"\x01"), InputStep { ret: false, text: "", pos: 0, out: "" }),
                (InputOp::Key(b"\x7f"), InputStep { ret: false, text: "", pos: 0, out: "" }),
                (InputOp::Key(b"\x05"), InputStep { ret: false, text: "", pos: 0, out: "" }),
                (InputOp::Key(b"\x08"), InputStep { ret: false, text: "", pos: 0, out: "" }),
                (InputOp::Key(b"\x15"), InputStep { ret: false, text: "", pos: 0, out: "" }),
                (InputOp::Key(b"\x15"), InputStep { ret: false, text: "", pos: 0, out: "" }),
                (InputOp::Render("Filter\u{2026}", true, 5, "\u{1b}[4m"), InputStep { ret: false, text: "", pos: 0, out: "\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[2mFil\u{2026}\u{1b}[0m" }),
                (InputOp::Render("Filter\u{2026}", false, 5, "\u{1b}[4m"), InputStep { ret: false, text: "", pos: 0, out: "\u{1b}[4m\u{1b}[2mFilt\u{2026}\u{1b}[0m" }),
            ],
        ),
        (
            "wide",
            &[
                (InputOp::Set("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}"), InputStep { ret: false, text: "\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", pos: 7, out: "" }),
                (InputOp::Render("", true, 4, ""), InputStep { ret: false, text: "\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", pos: 7, out: "\u{30c8}\u{1b}[0m\u{1b}[7m \u{1b}[0m \u{1b}[0m" }),
                (InputOp::Render("", true, 5, ""), InputStep { ret: false, text: "\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", pos: 7, out: "\u{30b9}\u{30c8}\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[0m" }),
                (InputOp::Key(b"\x1b[D"), InputStep { ret: false, text: "\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", pos: 6, out: "" }),
                (InputOp::Key(b"\x1b[D"), InputStep { ret: false, text: "\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", pos: 5, out: "" }),
                (InputOp::Key(b"\x1b[D"), InputStep { ret: false, text: "\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", pos: 4, out: "" }),
                (InputOp::Render("", true, 4, ""), InputStep { ret: false, text: "\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", pos: 4, out: "\u{30c6}\u{1b}[0m\u{1b}[7m\u{30ad}\u{1b}[0m\u{1b}[0m" }),
                (InputOp::Render("", true, 1, ""), InputStep { ret: false, text: "\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", pos: 4, out: " \u{1b}[0m" }),
                (InputOp::Render("", true, 2, ""), InputStep { ret: false, text: "\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", pos: 4, out: "\u{1b}[0m\u{1b}[7m\u{30ad}\u{1b}[0m\u{1b}[0m" }),
                (InputOp::Key(b"\x1b[1~"), InputStep { ret: false, text: "\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", pos: 0, out: "" }),
                (InputOp::Render("", true, 3, "\u{1b}[4m"), InputStep { ret: false, text: "\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", pos: 0, out: "\u{1b}[4m\u{1b}[0m\u{1b}[7m\u{65e5}\u{1b}[0m\u{1b}[4m \u{1b}[0m" }),
                (InputOp::Key(b"\x1b[1;5D"), InputStep { ret: false, text: "\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", pos: 0, out: "" }),
                (InputOp::Key(b"\x1b[4~"), InputStep { ret: false, text: "\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", pos: 7, out: "" }),
                (InputOp::Key(b"\x1b[1;5D"), InputStep { ret: false, text: "\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", pos: 0, out: "" }),
            ],
        ),
        (
            "controls",
            &[
                (InputOp::Set("a\u{9}b\u{1}c\u{1b}[31md"), InputStep { ret: false, text: "a\u{9}b\u{1}c\u{1b}[31md", pos: 11, out: "" }),
                (InputOp::Render("ph", false, 12, ""), InputStep { ret: false, text: "a\u{9}b\u{1}c\u{1b}[31md", pos: 11, out: "a    bcd    \u{1b}[0m" }),
                (InputOp::Render("ph", true, 12, ""), InputStep { ret: false, text: "a\u{9}b\u{1}c\u{1b}[31md", pos: 11, out: "a b c [31md\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[0m" }),
                (InputOp::Key(b"\x1b[Z"), InputStep { ret: false, text: "a\u{9}b\u{1}c\u{1b}[31md", pos: 11, out: "" }),
                (InputOp::Key(b"\x1b[99~"), InputStep { ret: false, text: "a\u{9}b\u{1}c\u{1b}[31md", pos: 11, out: "" }),
                (InputOp::Key(b"\x1b\x7f"), InputStep { ret: true, text: "a\u{9}b\u{1}c\u{1b}[", pos: 7, out: "" }),
                (InputOp::Key(b"x\x00y\x7fz\xff\xc3"), InputStep { ret: true, text: "a\u{9}b\u{1}c\u{1b}[xyz", pos: 10, out: "" }),
                (InputOp::Key(b"\x1bx"), InputStep { ret: false, text: "a\u{9}b\u{1}c\u{1b}[xyz", pos: 10, out: "" }),
                (InputOp::Key(b"ab\x0d\x0a"), InputStep { ret: true, text: "a\u{9}b\u{1}c\u{1b}[xyzab", pos: 12, out: "" }),
                (InputOp::Render("ph", true, 20, "\u{1b}[4m"), InputStep { ret: false, text: "a\u{9}b\u{1}c\u{1b}[xyzab", pos: 12, out: "\u{1b}[4ma b c [xyzab\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m       \u{1b}[0m" }),
            ],
        ),
        (
            "emoji",
            &[
                (InputOp::Key(b"\xf0\x9f\x91\xa8\xe2\x80\x8d\xf0\x9f\x91\xa9\xe2\x80\x8d\xf0\x9f\x91\xa7"), InputStep { ret: true, text: "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", pos: 5, out: "" }),
                (InputOp::Key(b"e\xcc\x81"), InputStep { ret: true, text: "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}e\u{301}", pos: 7, out: "" }),
                (InputOp::Render("", true, 3, ""), InputStep { ret: false, text: "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}e\u{301}", pos: 7, out: "e\u{301}\u{1b}[0m\u{1b}[7m \u{1b}[0m \u{1b}[0m" }),
                (InputOp::Render("", true, 4, ""), InputStep { ret: false, text: "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}e\u{301}", pos: 7, out: "\u{200d}\u{1f467}e\u{301}\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[0m" }),
                (InputOp::Key(b"\x1b[D"), InputStep { ret: false, text: "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}e\u{301}", pos: 6, out: "" }),
                (InputOp::Key(b"\x1b[D"), InputStep { ret: false, text: "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}e\u{301}", pos: 5, out: "" }),
                (InputOp::Render("", true, 2, ""), InputStep { ret: false, text: "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}e\u{301}", pos: 5, out: "\u{1b}[0m\u{1b}[7me\u{1b}[0m\u{301} \u{1b}[0m" }),
                (InputOp::Key(b"\x1b[3~"), InputStep { ret: true, text: "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\u{301}", pos: 5, out: "" }),
                (InputOp::Render("", false, 9, ""), InputStep { ret: false, text: "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\u{301}", pos: 5, out: "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\u{301}   \u{1b}[0m" }),
            ],
        ),
        (
            "empty",
            &[
                (InputOp::Key(b""), InputStep { ret: false, text: "", pos: 0, out: "" }),
                (InputOp::Key(b"\x7f"), InputStep { ret: false, text: "", pos: 0, out: "" }),
                (InputOp::Key(b"\x1b[3~"), InputStep { ret: false, text: "", pos: 0, out: "" }),
                (InputOp::Key(b"\x17"), InputStep { ret: false, text: "", pos: 0, out: "" }),
                (InputOp::Key(b"\x1b[D"), InputStep { ret: false, text: "", pos: 0, out: "" }),
                (InputOp::Key(b"\x1b[C"), InputStep { ret: false, text: "", pos: 0, out: "" }),
                (InputOp::Render("Search", true, 4, ""), InputStep { ret: false, text: "", pos: 0, out: "\u{1b}[7m \u{1b}[0m\u{1b}[2mSe\u{2026}\u{1b}[0m" }),
                (InputOp::Render("Search", false, 4, "\u{1b}[4m"), InputStep { ret: false, text: "", pos: 0, out: "\u{1b}[4m\u{1b}[2mSea\u{2026}\u{1b}[0m" }),
                (InputOp::Render("Search", true, 1, ""), InputStep { ret: false, text: "", pos: 0, out: "\u{1b}[7m \u{1b}[0m\u{1b}[2m\u{1b}[0m" }),
                (InputOp::Render("Search", true, 0, ""), InputStep { ret: false, text: "", pos: 0, out: "" }),
                (InputOp::Render("Search", false, -1, ""), InputStep { ret: false, text: "", pos: 0, out: "" }),
            ],
        ),
    ];

    #[rustfmt::skip]
    const FIELDS: &[(&str, i64, bool, i64, &str, &str)] = &[
        ("", 0, false, 0, "", ""),
        ("", 0, true, 0, "\u{1b}[4m", ""),
        ("", 0, false, 1, "", "\u{1b}[2m\u{2026}\u{1b}[0m"),
        ("", 0, true, 1, "\u{1b}[4m", "\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[2m\u{1b}[0m"),
        ("", 0, false, 3, "", "\u{1b}[2mFi\u{2026}\u{1b}[0m"),
        ("", 0, true, 3, "\u{1b}[4m", "\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[2mF\u{2026}\u{1b}[0m"),
        ("", 0, false, 5, "", "\u{1b}[2mFilt\u{2026}\u{1b}[0m"),
        ("", 0, true, 5, "\u{1b}[4m", "\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[2mFil\u{2026}\u{1b}[0m"),
        ("", 0, false, 9, "", "\u{1b}[2mFilter\u{2026}  \u{1b}[0m"),
        ("", 0, true, 9, "\u{1b}[4m", "\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[2mFilter\u{2026} \u{1b}[0m"),
        ("", 0, false, 0, "", ""),
        ("", 0, true, 0, "\u{1b}[4m", ""),
        ("", 0, false, 1, "", "\u{1b}[2m\u{2026}\u{1b}[0m"),
        ("", 0, true, 1, "\u{1b}[4m", "\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[2m\u{1b}[0m"),
        ("", 0, false, 3, "", "\u{1b}[2mFi\u{2026}\u{1b}[0m"),
        ("", 0, true, 3, "\u{1b}[4m", "\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[2mF\u{2026}\u{1b}[0m"),
        ("", 0, false, 5, "", "\u{1b}[2mFilt\u{2026}\u{1b}[0m"),
        ("", 0, true, 5, "\u{1b}[4m", "\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[2mFil\u{2026}\u{1b}[0m"),
        ("", 0, false, 9, "", "\u{1b}[2mFilter\u{2026}  \u{1b}[0m"),
        ("", 0, true, 9, "\u{1b}[4m", "\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[2mFilter\u{2026} \u{1b}[0m"),
        ("", 0, false, 0, "", ""),
        ("", 0, true, 0, "\u{1b}[4m", ""),
        ("", 0, false, 1, "", "\u{1b}[2m\u{2026}\u{1b}[0m"),
        ("", 0, true, 1, "\u{1b}[4m", "\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[2m\u{1b}[0m"),
        ("", 0, false, 3, "", "\u{1b}[2mFi\u{2026}\u{1b}[0m"),
        ("", 0, true, 3, "\u{1b}[4m", "\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[2mF\u{2026}\u{1b}[0m"),
        ("", 0, false, 5, "", "\u{1b}[2mFilt\u{2026}\u{1b}[0m"),
        ("", 0, true, 5, "\u{1b}[4m", "\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[2mFil\u{2026}\u{1b}[0m"),
        ("", 0, false, 9, "", "\u{1b}[2mFilter\u{2026}  \u{1b}[0m"),
        ("", 0, true, 9, "\u{1b}[4m", "\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[2mFilter\u{2026} \u{1b}[0m"),
        ("", 3, false, 0, "", ""),
        ("", 3, true, 0, "\u{1b}[4m", ""),
        ("", 3, false, 1, "", "\u{1b}[2m\u{2026}\u{1b}[0m"),
        ("", 3, true, 1, "\u{1b}[4m", "\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[2m\u{1b}[0m"),
        ("", 3, false, 3, "", "\u{1b}[2mFi\u{2026}\u{1b}[0m"),
        ("", 3, true, 3, "\u{1b}[4m", "\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[2mF\u{2026}\u{1b}[0m"),
        ("", 3, false, 5, "", "\u{1b}[2mFilt\u{2026}\u{1b}[0m"),
        ("", 3, true, 5, "\u{1b}[4m", "\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[2mFil\u{2026}\u{1b}[0m"),
        ("", 3, false, 9, "", "\u{1b}[2mFilter\u{2026}  \u{1b}[0m"),
        ("", 3, true, 9, "\u{1b}[4m", "\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[2mFilter\u{2026} \u{1b}[0m"),
        ("abc", 0, false, 0, "", ""),
        ("abc", 0, true, 0, "\u{1b}[4m", ""),
        ("abc", 0, false, 1, "", "\u{2026}\u{1b}[0m"),
        ("abc", 0, true, 1, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7ma\u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("abc", 0, false, 3, "", "abc\u{1b}[0m"),
        ("abc", 0, true, 3, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7ma\u{1b}[0m\u{1b}[4mbc\u{1b}[0m"),
        ("abc", 0, false, 5, "", "abc  \u{1b}[0m"),
        ("abc", 0, true, 5, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7ma\u{1b}[0m\u{1b}[4mbc  \u{1b}[0m"),
        ("abc", 0, false, 9, "", "abc      \u{1b}[0m"),
        ("abc", 0, true, 9, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7ma\u{1b}[0m\u{1b}[4mbc      \u{1b}[0m"),
        ("abc", 1, false, 0, "", ""),
        ("abc", 1, true, 0, "\u{1b}[4m", ""),
        ("abc", 1, false, 1, "", "\u{2026}\u{1b}[0m"),
        ("abc", 1, true, 1, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7mb\u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("abc", 1, false, 3, "", "abc\u{1b}[0m"),
        ("abc", 1, true, 3, "\u{1b}[4m", "\u{1b}[4ma\u{1b}[0m\u{1b}[7mb\u{1b}[0m\u{1b}[4mc\u{1b}[0m"),
        ("abc", 1, false, 5, "", "abc  \u{1b}[0m"),
        ("abc", 1, true, 5, "\u{1b}[4m", "\u{1b}[4ma\u{1b}[0m\u{1b}[7mb\u{1b}[0m\u{1b}[4mc  \u{1b}[0m"),
        ("abc", 1, false, 9, "", "abc      \u{1b}[0m"),
        ("abc", 1, true, 9, "\u{1b}[4m", "\u{1b}[4ma\u{1b}[0m\u{1b}[7mb\u{1b}[0m\u{1b}[4mc      \u{1b}[0m"),
        ("abc", 3, false, 0, "", ""),
        ("abc", 3, true, 0, "\u{1b}[4m", ""),
        ("abc", 3, false, 1, "", "\u{2026}\u{1b}[0m"),
        ("abc", 3, true, 1, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("abc", 3, false, 3, "", "abc\u{1b}[0m"),
        ("abc", 3, true, 3, "\u{1b}[4m", "\u{1b}[4mbc\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("abc", 3, false, 5, "", "abc  \u{1b}[0m"),
        ("abc", 3, true, 5, "\u{1b}[4m", "\u{1b}[4mabc\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m \u{1b}[0m"),
        ("abc", 3, false, 9, "", "abc      \u{1b}[0m"),
        ("abc", 3, true, 9, "\u{1b}[4m", "\u{1b}[4mabc\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m     \u{1b}[0m"),
        ("abc", 1, false, 0, "", ""),
        ("abc", 1, true, 0, "\u{1b}[4m", ""),
        ("abc", 1, false, 1, "", "\u{2026}\u{1b}[0m"),
        ("abc", 1, true, 1, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7mb\u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("abc", 1, false, 3, "", "abc\u{1b}[0m"),
        ("abc", 1, true, 3, "\u{1b}[4m", "\u{1b}[4ma\u{1b}[0m\u{1b}[7mb\u{1b}[0m\u{1b}[4mc\u{1b}[0m"),
        ("abc", 1, false, 5, "", "abc  \u{1b}[0m"),
        ("abc", 1, true, 5, "\u{1b}[4m", "\u{1b}[4ma\u{1b}[0m\u{1b}[7mb\u{1b}[0m\u{1b}[4mc  \u{1b}[0m"),
        ("abc", 1, false, 9, "", "abc      \u{1b}[0m"),
        ("abc", 1, true, 9, "\u{1b}[4m", "\u{1b}[4ma\u{1b}[0m\u{1b}[7mb\u{1b}[0m\u{1b}[4mc      \u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 0, false, 0, "", ""),
        ("h\u{e9}llo w\u{f6}rld", 0, true, 0, "\u{1b}[4m", ""),
        ("h\u{e9}llo w\u{f6}rld", 0, false, 1, "", "\u{2026}\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 0, true, 1, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7mh\u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 0, false, 3, "", "h\u{e9}\u{2026}\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 0, true, 3, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7mh\u{1b}[0m\u{1b}[4m\u{e9}l\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 0, false, 5, "", "h\u{e9}ll\u{2026}\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 0, true, 5, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7mh\u{1b}[0m\u{1b}[4m\u{e9}llo\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 0, false, 9, "", "h\u{e9}llo w\u{f6}\u{2026}\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 0, true, 9, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7mh\u{1b}[0m\u{1b}[4m\u{e9}llo w\u{f6}r\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 5, false, 0, "", ""),
        ("h\u{e9}llo w\u{f6}rld", 5, true, 0, "\u{1b}[4m", ""),
        ("h\u{e9}llo w\u{f6}rld", 5, false, 1, "", "\u{2026}\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 5, true, 1, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 5, false, 3, "", "h\u{e9}\u{2026}\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 5, true, 3, "\u{1b}[4m", "\u{1b}[4mlo\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 5, false, 5, "", "h\u{e9}ll\u{2026}\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 5, true, 5, "\u{1b}[4m", "\u{1b}[4m\u{e9}llo\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 5, false, 9, "", "h\u{e9}llo w\u{f6}\u{2026}\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 5, true, 9, "\u{1b}[4m", "\u{1b}[4mh\u{e9}llo\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4mw\u{f6}r\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 11, false, 0, "", ""),
        ("h\u{e9}llo w\u{f6}rld", 11, true, 0, "\u{1b}[4m", ""),
        ("h\u{e9}llo w\u{f6}rld", 11, false, 1, "", "\u{2026}\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 11, true, 1, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 11, false, 3, "", "h\u{e9}\u{2026}\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 11, true, 3, "\u{1b}[4m", "\u{1b}[4mld\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 11, false, 5, "", "h\u{e9}ll\u{2026}\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 11, true, 5, "\u{1b}[4m", "\u{1b}[4m\u{f6}rld\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 11, false, 9, "", "h\u{e9}llo w\u{f6}\u{2026}\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 11, true, 9, "\u{1b}[4m", "\u{1b}[4mlo w\u{f6}rld\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 11, false, 0, "", ""),
        ("h\u{e9}llo w\u{f6}rld", 11, true, 0, "\u{1b}[4m", ""),
        ("h\u{e9}llo w\u{f6}rld", 11, false, 1, "", "\u{2026}\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 11, true, 1, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 11, false, 3, "", "h\u{e9}\u{2026}\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 11, true, 3, "\u{1b}[4m", "\u{1b}[4mld\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 11, false, 5, "", "h\u{e9}ll\u{2026}\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 11, true, 5, "\u{1b}[4m", "\u{1b}[4m\u{f6}rld\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 11, false, 9, "", "h\u{e9}llo w\u{f6}\u{2026}\u{1b}[0m"),
        ("h\u{e9}llo w\u{f6}rld", 11, true, 9, "\u{1b}[4m", "\u{1b}[4mlo w\u{f6}rld\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 0, false, 0, "", ""),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 0, true, 0, "\u{1b}[4m", ""),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 0, false, 1, "", "\u{2026}\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 0, true, 1, "\u{1b}[4m", "\u{1b}[4m \u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 0, false, 3, "", "\u{65e5}\u{2026}\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 0, true, 3, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7m\u{65e5}\u{1b}[0m\u{1b}[4m \u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 0, false, 5, "", "\u{65e5}\u{672c}\u{2026}\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 0, true, 5, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7m\u{65e5}\u{1b}[0m\u{1b}[4m\u{672c} \u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 0, false, 9, "", "\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{2026}\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 0, true, 9, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7m\u{65e5}\u{1b}[0m\u{1b}[4m\u{672c}\u{8a9e}\u{30c6} \u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 3, false, 0, "", ""),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 3, true, 0, "\u{1b}[4m", ""),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 3, false, 1, "", "\u{2026}\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 3, true, 1, "\u{1b}[4m", "\u{1b}[4m \u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 3, false, 3, "", "\u{65e5}\u{2026}\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 3, true, 3, "\u{1b}[4m", "\u{1b}[4m\u{8a9e} \u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 3, false, 5, "", "\u{65e5}\u{672c}\u{2026}\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 3, true, 5, "\u{1b}[4m", "\u{1b}[4m\u{672c}\u{8a9e} \u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 3, false, 9, "", "\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{2026}\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 3, true, 9, "\u{1b}[4m", "\u{1b}[4m\u{65e5}\u{672c}\u{8a9e}\u{1b}[0m\u{1b}[7m\u{30c6}\u{1b}[0m\u{1b}[4m \u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 7, false, 0, "", ""),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 7, true, 0, "\u{1b}[4m", ""),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 7, false, 1, "", "\u{2026}\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 7, true, 1, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 7, false, 3, "", "\u{65e5}\u{2026}\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 7, true, 3, "\u{1b}[4m", "\u{1b}[4m\u{30c8}\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 7, false, 5, "", "\u{65e5}\u{672c}\u{2026}\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 7, true, 5, "\u{1b}[4m", "\u{1b}[4m\u{30b9}\u{30c8}\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 7, false, 9, "", "\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{2026}\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 7, true, 9, "\u{1b}[4m", "\u{1b}[4m\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 9, false, 0, "", ""),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 9, true, 0, "\u{1b}[4m", ""),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 9, false, 1, "", "\u{2026}\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 9, true, 1, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 9, false, 3, "", "\u{65e5}\u{2026}\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 9, true, 3, "\u{1b}[4m", "\u{1b}[4m\u{30c8}\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 9, false, 5, "", "\u{65e5}\u{672c}\u{2026}\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 9, true, 5, "\u{1b}[4m", "\u{1b}[4m\u{30b9}\u{30c8}\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 9, false, 9, "", "\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{2026}\u{1b}[0m"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 9, true, 9, "\u{1b}[4m", "\u{1b}[4m\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 0, false, 0, "", ""),
        ("a\u{9}b\u{1}c", 0, true, 0, "\u{1b}[4m", ""),
        ("a\u{9}b\u{1}c", 0, false, 1, "", "\u{2026}\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 0, true, 1, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7ma\u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 0, false, 3, "", "a \u{2026}\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 0, true, 3, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7ma\u{1b}[0m\u{1b}[4m b\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 0, false, 5, "", "a   \u{2026}\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 0, true, 5, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7ma\u{1b}[0m\u{1b}[4m b c\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 0, false, 9, "", "a    bc  \u{1b}[0m"),
        ("a\u{9}b\u{1}c", 0, true, 9, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7ma\u{1b}[0m\u{1b}[4m b c    \u{1b}[0m"),
        ("a\u{9}b\u{1}c", 2, false, 0, "", ""),
        ("a\u{9}b\u{1}c", 2, true, 0, "\u{1b}[4m", ""),
        ("a\u{9}b\u{1}c", 2, false, 1, "", "\u{2026}\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 2, true, 1, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7mb\u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 2, false, 3, "", "a \u{2026}\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 2, true, 3, "\u{1b}[4m", "\u{1b}[4ma \u{1b}[0m\u{1b}[7mb\u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 2, false, 5, "", "a   \u{2026}\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 2, true, 5, "\u{1b}[4m", "\u{1b}[4ma \u{1b}[0m\u{1b}[7mb\u{1b}[0m\u{1b}[4m c\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 2, false, 9, "", "a    bc  \u{1b}[0m"),
        ("a\u{9}b\u{1}c", 2, true, 9, "\u{1b}[4m", "\u{1b}[4ma \u{1b}[0m\u{1b}[7mb\u{1b}[0m\u{1b}[4m c    \u{1b}[0m"),
        ("a\u{9}b\u{1}c", 5, false, 0, "", ""),
        ("a\u{9}b\u{1}c", 5, true, 0, "\u{1b}[4m", ""),
        ("a\u{9}b\u{1}c", 5, false, 1, "", "\u{2026}\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 5, true, 1, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 5, false, 3, "", "a \u{2026}\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 5, true, 3, "\u{1b}[4m", "\u{1b}[4m c\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 5, false, 5, "", "a   \u{2026}\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 5, true, 5, "\u{1b}[4m", "\u{1b}[4m b c\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 5, false, 9, "", "a    bc  \u{1b}[0m"),
        ("a\u{9}b\u{1}c", 5, true, 9, "\u{1b}[4m", "\u{1b}[4ma b c\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m   \u{1b}[0m"),
        ("a\u{9}b\u{1}c", 2, false, 0, "", ""),
        ("a\u{9}b\u{1}c", 2, true, 0, "\u{1b}[4m", ""),
        ("a\u{9}b\u{1}c", 2, false, 1, "", "\u{2026}\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 2, true, 1, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7mb\u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 2, false, 3, "", "a \u{2026}\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 2, true, 3, "\u{1b}[4m", "\u{1b}[4ma \u{1b}[0m\u{1b}[7mb\u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 2, false, 5, "", "a   \u{2026}\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 2, true, 5, "\u{1b}[4m", "\u{1b}[4ma \u{1b}[0m\u{1b}[7mb\u{1b}[0m\u{1b}[4m c\u{1b}[0m"),
        ("a\u{9}b\u{1}c", 2, false, 9, "", "a    bc  \u{1b}[0m"),
        ("a\u{9}b\u{1}c", 2, true, 9, "\u{1b}[4m", "\u{1b}[4ma \u{1b}[0m\u{1b}[7mb\u{1b}[0m\u{1b}[4m c    \u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 0, false, 0, "", ""),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 0, true, 0, "\u{1b}[4m", ""),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 0, false, 1, "", "\u{2026}\u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 0, true, 1, "\u{1b}[4m", "\u{1b}[4m \u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 0, false, 3, "", "\u{1f468}\u{200d}\u{2026}\u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 0, true, 3, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7m\u{1f468}\u{1b}[0m\u{1b}[4m\u{200d} \u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 0, false, 5, "", "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{2026}\u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 0, true, 5, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7m\u{1f468}\u{1b}[0m\u{1b}[4m\u{200d}\u{1f469}\u{200d} \u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 0, false, 9, "", "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x  \u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 0, true, 9, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7m\u{1f468}\u{1b}[0m\u{1b}[4m\u{200d}\u{1f469}\u{200d}\u{1f467}x  \u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 3, false, 0, "", ""),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 3, true, 0, "\u{1b}[4m", ""),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 3, false, 1, "", "\u{2026}\u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 3, true, 1, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7m\u{200d}\u{1b}[0m\u{1b}[4m \u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 3, false, 3, "", "\u{1f468}\u{200d}\u{2026}\u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 3, true, 3, "\u{1b}[4m", "\u{1b}[4m\u{200d}\u{1f469}\u{1b}[0m\u{1b}[7m\u{200d}\u{1b}[0m\u{1b}[4m \u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 3, false, 5, "", "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{2026}\u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 3, true, 5, "\u{1b}[4m", "\u{1b}[4m\u{1f468}\u{200d}\u{1f469}\u{1b}[0m\u{1b}[7m\u{200d}\u{1b}[0m\u{1b}[4m \u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 3, false, 9, "", "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x  \u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 3, true, 9, "\u{1b}[4m", "\u{1b}[4m\u{1f468}\u{200d}\u{1f469}\u{1b}[0m\u{1b}[7m\u{200d}\u{1b}[0m\u{1b}[4m\u{1f467}x  \u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 6, false, 0, "", ""),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 6, true, 0, "\u{1b}[4m", ""),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 6, false, 1, "", "\u{2026}\u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 6, true, 1, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 6, false, 3, "", "\u{1f468}\u{200d}\u{2026}\u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 6, true, 3, "\u{1b}[4m", "\u{1b}[4mx\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m \u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 6, false, 5, "", "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{2026}\u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 6, true, 5, "\u{1b}[4m", "\u{1b}[4m\u{200d}\u{1f467}x\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m \u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 6, false, 9, "", "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x  \u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 6, true, 9, "\u{1b}[4m", "\u{1b}[4m\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m \u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 5, false, 0, "", ""),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 5, true, 0, "\u{1b}[4m", ""),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 5, false, 1, "", "\u{2026}\u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 5, true, 1, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7mx\u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 5, false, 3, "", "\u{1f468}\u{200d}\u{2026}\u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 5, true, 3, "\u{1b}[4m", "\u{1b}[4m\u{200d}\u{1f467}\u{1b}[0m\u{1b}[7mx\u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 5, false, 5, "", "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{2026}\u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 5, true, 5, "\u{1b}[4m", "\u{1b}[4m\u{200d}\u{1f469}\u{200d}\u{1f467}\u{1b}[0m\u{1b}[7mx\u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 5, false, 9, "", "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x  \u{1b}[0m"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 5, true, 9, "\u{1b}[4m", "\u{1b}[4m\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\u{1b}[0m\u{1b}[7mx\u{1b}[0m\u{1b}[4m  \u{1b}[0m"),
        ("e\u{301}e", 0, false, 0, "", ""),
        ("e\u{301}e", 0, true, 0, "\u{1b}[4m", ""),
        ("e\u{301}e", 0, false, 1, "", "\u{2026}\u{1b}[0m"),
        ("e\u{301}e", 0, true, 1, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7me\u{1b}[0m\u{1b}[4m\u{301}\u{1b}[0m"),
        ("e\u{301}e", 0, false, 3, "", "e\u{301}e \u{1b}[0m"),
        ("e\u{301}e", 0, true, 3, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7me\u{1b}[0m\u{1b}[4m\u{301}e \u{1b}[0m"),
        ("e\u{301}e", 0, false, 5, "", "e\u{301}e   \u{1b}[0m"),
        ("e\u{301}e", 0, true, 5, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7me\u{1b}[0m\u{1b}[4m\u{301}e   \u{1b}[0m"),
        ("e\u{301}e", 0, false, 9, "", "e\u{301}e       \u{1b}[0m"),
        ("e\u{301}e", 0, true, 9, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7me\u{1b}[0m\u{1b}[4m\u{301}e       \u{1b}[0m"),
        ("e\u{301}e", 1, false, 0, "", ""),
        ("e\u{301}e", 1, true, 0, "\u{1b}[4m", ""),
        ("e\u{301}e", 1, false, 1, "", "\u{2026}\u{1b}[0m"),
        ("e\u{301}e", 1, true, 1, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7m\u{301}\u{1b}[0m\u{1b}[4me\u{1b}[0m"),
        ("e\u{301}e", 1, false, 3, "", "e\u{301}e \u{1b}[0m"),
        ("e\u{301}e", 1, true, 3, "\u{1b}[4m", "\u{1b}[4me\u{1b}[0m\u{1b}[7m\u{301}\u{1b}[0m\u{1b}[4me \u{1b}[0m"),
        ("e\u{301}e", 1, false, 5, "", "e\u{301}e   \u{1b}[0m"),
        ("e\u{301}e", 1, true, 5, "\u{1b}[4m", "\u{1b}[4me\u{1b}[0m\u{1b}[7m\u{301}\u{1b}[0m\u{1b}[4me   \u{1b}[0m"),
        ("e\u{301}e", 1, false, 9, "", "e\u{301}e       \u{1b}[0m"),
        ("e\u{301}e", 1, true, 9, "\u{1b}[4m", "\u{1b}[4me\u{1b}[0m\u{1b}[7m\u{301}\u{1b}[0m\u{1b}[4me       \u{1b}[0m"),
        ("e\u{301}e", 3, false, 0, "", ""),
        ("e\u{301}e", 3, true, 0, "\u{1b}[4m", ""),
        ("e\u{301}e", 3, false, 1, "", "\u{2026}\u{1b}[0m"),
        ("e\u{301}e", 3, true, 1, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("e\u{301}e", 3, false, 3, "", "e\u{301}e \u{1b}[0m"),
        ("e\u{301}e", 3, true, 3, "\u{1b}[4m", "\u{1b}[4me\u{301}e\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("e\u{301}e", 3, false, 5, "", "e\u{301}e   \u{1b}[0m"),
        ("e\u{301}e", 3, true, 5, "\u{1b}[4m", "\u{1b}[4me\u{301}e\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m  \u{1b}[0m"),
        ("e\u{301}e", 3, false, 9, "", "e\u{301}e       \u{1b}[0m"),
        ("e\u{301}e", 3, true, 9, "\u{1b}[4m", "\u{1b}[4me\u{301}e\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m      \u{1b}[0m"),
        ("e\u{301}e", 4, false, 0, "", ""),
        ("e\u{301}e", 4, true, 0, "\u{1b}[4m", ""),
        ("e\u{301}e", 4, false, 1, "", "\u{2026}\u{1b}[0m"),
        ("e\u{301}e", 4, true, 1, "\u{1b}[4m", "\u{1b}[4m\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("e\u{301}e", 4, false, 3, "", "e\u{301}e \u{1b}[0m"),
        ("e\u{301}e", 4, true, 3, "\u{1b}[4m", "\u{1b}[4me\u{301}e\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m\u{1b}[0m"),
        ("e\u{301}e", 4, false, 5, "", "e\u{301}e   \u{1b}[0m"),
        ("e\u{301}e", 4, true, 5, "\u{1b}[4m", "\u{1b}[4me\u{301}e\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m  \u{1b}[0m"),
        ("e\u{301}e", 4, false, 9, "", "e\u{301}e       \u{1b}[0m"),
        ("e\u{301}e", 4, true, 9, "\u{1b}[4m", "\u{1b}[4me\u{301}e\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[4m      \u{1b}[0m"),
    ];
}
