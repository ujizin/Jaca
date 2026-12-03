//! Terminal control with the standard library only: stty for raw mode and size, ANSI escapes
//! for drawing.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread;
use std::time::Duration;

use crossbeam_channel::Sender;

use crate::*;

pub fn stty_run(args: &[&str]) -> Res<String> {
    // exec.Command("stty") looks stty up in $PATH first and fails with exec.Error's text.
    let stty = go_look_path("stty")?;
    let out = Command::new(stty)
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()?;
    if !out.status.success() {
        return Err(exit_status_text(&out.status).into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// print_now writes text to stdout at once, as Go's unbuffered fmt.Print does. A failed write is
/// dropped, as fmt.Print's error is.
fn print_now(text: &str) {
    go_print_std(1, text);
}

/// write_fd_all writes data to fd in full, as Go's os.File Write does: a partial write goes on
/// from where it stopped, and on a non-blocking descriptor a write that would block waits until
/// fd takes more. A failed write drops the rest.
fn write_fd_all(fd: i32, mut data: &[u8]) {
    use std::os::fd::FromRawFd;
    // SAFETY: fd is one of the process's standard descriptors, which stay open; ManuallyDrop
    // keeps the File from closing it.
    let mut file = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(fd) });
    while !data.is_empty() {
        match file.write(data) {
            Ok(0) => return,
            Ok(n) => data = data.get(n..).unwrap_or(&[]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if !wait_fd(fd, POLLOUT) {
                    return;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe && (fd == 1 || fd == 2) => {
                std_pipe_closed();
                return;
            }
            Err(_) => return,
        }
    }
}

/// go_print_std writes text to stdout (fd 1) or stderr (fd 2) at once, as Go's unbuffered
/// fmt.Fprint to os.Stdout or os.Stderr does. The crate's println! and eprintln! call it.
pub fn go_print_std(fd: i32, text: &str) {
    let _ = std::io::stdout().lock().flush();
    write_fd_all(fd, text.as_bytes());
}

/// std_pipe_closed ends the process with SIGPIPE, as Go's runtime does when a write to fd 1 or 2
/// fails with EPIPE: no message, exit status 141 in a shell. Rust's runtime ignores SIGPIPE, so
/// the default action is put back first.
fn std_pipe_closed() {
    unsafe extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
        fn raise(sig: i32) -> i32;
    }
    const SIGPIPE: i32 = 13;
    const SIG_DFL: usize = 0;
    // SAFETY: signal and raise take plain integers; SIG_DFL is the default action.
    unsafe {
        signal(SIGPIPE, SIG_DFL);
        raise(SIGPIPE);
    }
}

/// drop_go_ignored_signals catches and drops the signals Go's runtime catches and drops when no
/// signal.Notify asks for them: SIGUSR1, SIGUSR2, SIGALRM, SIGVTALRM, SIGPROF, SIGXCPU and
/// SIGXFSZ. Their default action would end the process without restoring the terminal. A
/// caught signal goes back to its default action in a child at exec, as in Go. With SIGXFSZ
/// caught, a write past the file size limit fails with EFBIG.
pub fn drop_go_ignored_signals() {
    use signal_hook::consts::{SIGALRM, SIGPROF, SIGUSR1, SIGUSR2, SIGVTALRM, SIGXCPU, SIGXFSZ};
    static DROPPED: AtomicBool = AtomicBool::new(false);
    static FLAG: LazyLock<Arc<AtomicBool>> = LazyLock::new(|| Arc::new(AtomicBool::new(false)));
    if DROPPED.swap(true, Ordering::SeqCst) {
        return;
    }
    for sig in [SIGUSR1, SIGUSR2, SIGALRM, SIGVTALRM, SIGPROF, SIGXCPU, SIGXFSZ] {
        // A signal that can't be caught keeps its default action, and the process runs on.
        let _ = signal_hook::flag::register(sig, Arc::clone(&FLAG));
    }
}

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

const POLLIN: i16 = 0x1;
const POLLOUT: i16 = 0x4;

unsafe extern "C" {
    fn poll(fds: *mut PollFd, nfds: u32, timeout: i32) -> i32;
}

/// wait_fd waits until fd is ready for events (or reports a hangup or an error, which the next
/// read or write then returns). It is how Go's poller parks a read or a write on a non-blocking
/// descriptor. False when poll itself fails.
fn wait_fd(fd: i32, events: i16) -> bool {
    loop {
        let mut pfd = PollFd { fd, events, revents: 0 };
        // SAFETY: pfd is a valid pollfd for the length of the call.
        if unsafe { poll(&mut pfd, 1, -1) } >= 0 {
            return true;
        }
        if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return false;
        }
    }
}

// Once the terminal is restored, paint drops frames, so a frame the main loop was building when a
// signal arrived can't land on the primary screen. paint and restore share SCREEN_MU, so the
// restore sequence never interleaves with a frame. A paint stuck in a write (Herdr not reading
// the pty) would then block restore too; the signal path bounds that wait instead of skipping
// the lock.
pub static SCREEN_MU: Mutex<()> = Mutex::new(());
pub static RESTORED: AtomicBool = AtomicBool::new(false);

/// paint writes one frame, unless the terminal was already restored.
pub fn paint(frame: &str) {
    let _screen = lock(&SCREEN_MU);
    if !RESTORED.load(Ordering::SeqCst) {
        print_now(frame);
    }
}

// The rows last painted, so paint_rows rewrites only the ones that changed. Cleared when the
// terminal size is read, since a resize invalidates what is on screen. Only the pane's main loop
// reads or writes it.
pub static SHOWN_ROWS: Mutex<Vec<String>> = Mutex::new(Vec::new());
pub static SHOWN_VALID: AtomicBool = AtomicBool::new(false);

/// paint_rows draws a frame given as its rows from the top, each at most the pane's width and
/// ending with its styles reset. A row equal to the one already on screen is not rewritten, and
/// nothing is cleared first, so a redraw with the same text writes nothing and the pane doesn't
/// blink. A changed row is erased and rewritten in the same write, inside a synchronized update
/// where the terminal supports one.
pub fn paint_rows(rows: &[String]) {
    let update = rows_update(rows);
    if !update.is_empty() {
        paint(&update);
    }
}

/// rows_update is what paint_rows writes for rows ("" for nothing), and records them as shown.
fn rows_update(rows: &[String]) -> String {
    let mut shown = lock(&SHOWN_ROWS);
    let mut b = String::new();
    if !SHOWN_VALID.load(Ordering::SeqCst) {
        b.push_str("\x1b[H\x1b[2J");
        shown.clear();
    }
    for (i, row) in rows.iter().enumerate() {
        if shown.get(i) == Some(row) {
            continue;
        }
        // Erased before the text rather than after: after a full-width row the cursor still sits
        // on the last cell, which an erase to the end of the line would blank.
        b.push_str(&format!("\x1b[{};1H\x1b[2K{}", i + 1, row));
    }
    for i in rows.len()..shown.len() {
        b.push_str(&format!("\x1b[{};1H\x1b[2K", i + 1));
    }
    *shown = rows.to_vec();
    SHOWN_VALID.store(true, Ordering::SeqCst);
    if b.is_empty() {
        return String::new();
    }
    format!("\x1b[?2026h{b}\x1b[?2026l")
}

// PANEL_STYLE is what a popup is drawn on and BORDER_STYLE what its border is drawn in: Herdr's
// panel and accent colors (herdrtheme.rs), or nothing where they aren't known, so the pane's
// default colors show.
pub static PANEL_STYLE: LazyLock<String> = LazyLock::new(|| theme_panel(&HERDR_THEME));
pub static BORDER_STYLE: LazyLock<String> = LazyLock::new(|| theme_accent(&HERDR_THEME));
/// SECTION_STYLE is a section title inside a panel: bold, in the accent.
pub static SECTION_STYLE: LazyLock<String> =
    LazyLock::new(|| format!("{SGR_BOLD}{}", theme_accent(&HERDR_THEME)));
pub static BUTTON_STYLE: LazyLock<String> = LazyLock::new(|| theme_button(&HERDR_THEME));

// The labels of a popup's close button, as in Herdr's own overlays: at its top right, it closes
// the popup, or goes back a step where there is one.
pub const ESC_CLOSE: &str = " esc close ";
pub const ESC_BACK: &str = " esc back ";

/// close_button draws a popup's close button.
pub fn close_button(label: &str) -> String {
    format!("{}{label}{SGR_RESET}", *BUTTON_STYLE)
}

/// framed colors a popup row's border: the whole row when it is a border (top, bottom or a
/// separator), else its first and last cells.
pub fn framed(row: &str) -> String {
    framed_in(row, &BORDER_STYLE)
}

/// framed_in is framed with the border drawn in border_style.
fn framed_in(row: &str, border_style: &str) -> String {
    if border_style.is_empty() || row.is_empty() {
        return row.to_string();
    }
    let rs: Vec<char> = row.chars().collect();
    match rs.first() {
        Some('╭' | '╰' | '├') => {
            // A title inside the border resets the styles; the border's color comes back after it.
            return format!(
                "{border_style}{}{SGR_RESET}",
                row.replace(SGR_RESET, &format!("{SGR_RESET}{border_style}"))
            );
        }
        Some('│') if rs.len() > 1 && rs.last() == Some(&'│') => {
            let inner: String = rs[1..rs.len() - 1].iter().collect();
            return format!("{border_style}│{SGR_RESET}{inner}{border_style}│{SGR_RESET}");
        }
        _ => {}
    }
    row.to_string()
}

/// on_panel puts a drawn row on the panel: its colors, if it has any, come back after every style
/// reset inside the row, and the row is filled out to w cells.
pub fn on_panel(row: &str, w: i64) -> String {
    on_row(row, &PANEL_STYLE, w)
}

// Cleanups to run when a signal ends the process (deferred calls don't run then). Each must bound
// its own time, so the process still exits. (Go's exitHooksMu and exitHooks.)
pub static EXIT_HOOKS: Mutex<Vec<Arc<dyn Fn() + Send + Sync>>> = Mutex::new(Vec::new());

/// on_signal_exit registers f to run, after the terminal is restored, when a signal ends the pane.
pub fn on_signal_exit(f: Box<dyn Fn() + Send + Sync>) {
    lock(&EXIT_HOOKS).push(Arc::from(f));
}

/// Restore puts the terminal back as enter_raw found it. It is safe to call more than once, from
/// any thread.
pub type Restore = Arc<dyn Fn() + Send + Sync>;

/// enter_raw switches the terminal to raw mode on the alternate screen and returns a restore func,
/// safe to call more than once. SIGTERM, SIGHUP and SIGINT (Herdr closing the pane) restore the
/// terminal before the process exits, since deferred calls don't run then.
pub fn enter_raw() -> Res<Restore> {
    let saved = stty_run(&["-g"])?;
    stty_run(&["raw", "-echo"])?;
    print_now(&format!("\x1b[?1049h\x1b[?25l\x1b[?7l{MODIFY_KEYS_ON}"));
    refresh_term_size();
    // The first caller restores; later ones wait (bounded) until it has finished, so main can't
    // print or exit while the terminal is still half restored. Dropping the sender is Go's
    // close(restoreDone).
    let (done_tx, restore_done) = crossbeam_channel::bounded::<()>(0);
    let done_tx = Mutex::new(Some(done_tx));
    let restore: Restore = Arc::new(move || {
        if RESTORED.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            let _ = restore_done.recv_timeout(Duration::from_secs(1));
            return;
        }
        // The tty mode first: stty doesn't write to the pty, so a paint stuck in a write can't
        // leave the terminal raw.
        let _ = stty_run(&[&saved]);
        {
            let _screen = lock(&SCREEN_MU);
            print_now(&format!("{MOUSE_OFF}{MODIFY_KEYS_OFF}\x1b[?7h\x1b[?25h\x1b[?1049l"));
        }
        lock(&done_tx).take();
    });
    exit_on_signal(Arc::clone(&restore));
    Ok(restore)
}

/// exit_on_signal restores the terminal and runs the exit hooks when SIGTERM, SIGHUP or SIGINT
/// arrives, then exits with 128 + the signal. A process that can't watch for them runs on.
fn exit_on_signal(restore: Restore) {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    let Ok(mut sigs) = signal_hook::iterator::Signals::new([SIGTERM, SIGHUP, SIGINT]) else {
        return;
    };
    thread::spawn(move || {
        let Some(sig) = sigs.forever().next() else { return };
        // Restore and the hooks can block (a write to a pty nobody reads): give them a bounded
        // time, then exit regardless.
        let (done_tx, done) = crossbeam_channel::bounded::<()>(0);
        thread::spawn(move || {
            let _done = done_tx;
            restore();
            let hooks = lock(&EXIT_HOOKS).clone();
            for h in hooks {
                h();
            }
        });
        let _ = done.recv_timeout(Duration::from_millis(500));
        std::process::exit(128 + sig);
    });
}

// The terminal size, read once on entering raw mode and again on SIGWINCH, so drawing doesn't
// fork stty every frame. Only the pane's main loop reads or writes it.
pub static TERM_ROWS: AtomicI64 = AtomicI64::new(24);
pub static TERM_COLS: AtomicI64 = AtomicI64::new(80);

/// term_size returns the cached rows, cols.
pub fn term_size() -> (i64, i64) {
    (TERM_ROWS.load(Ordering::SeqCst), TERM_COLS.load(Ordering::SeqCst))
}

/// put_term_size sets the cached size (Go's `termRows, termCols = r, c`).
pub fn put_term_size(rows: i64, cols: i64) {
    TERM_ROWS.store(rows, Ordering::SeqCst);
    TERM_COLS.store(cols, Ordering::SeqCst);
}

/// refresh_term_size re-reads the size (24x80 when unknown). Call it on SIGWINCH.
pub fn refresh_term_size() {
    let (rows, cols) = query_term_size();
    put_term_size(rows, cols);
    SHOWN_VALID.store(false, Ordering::SeqCst);
}

pub fn query_term_size() -> (i64, i64) {
    if let Ok(out) = stty_run(&["size"]) {
        let parts: Vec<&str> = out.split_whitespace().collect();
        if let [r, c] = parts.as_slice()
            && let (Ok(r), Ok(c)) = (r.parse::<i64>(), c.parse::<i64>())
            && r > 0
            && c > 0
        {
            return (r, c);
        }
    }
    (24, 80)
}

pub const SGR_RESET: &str = "\x1b[0m";
pub const SGR_BOLD: &str = "\x1b[1m";
pub const SGR_DIM: &str = "\x1b[2m";
pub const SGR_REV: &str = "\x1b[7m";

// The colors the panes draw with: the terminal palette's, or the user's Herdr theme override
// for that token (herdrtheme.rs). COLOR_X is the bare SGR parameters, to combine with others.
pub static COLOR_RED: LazyLock<String> = LazyLock::new(|| theme_fg(&HERDR_THEME, "red", "31"));
pub static COLOR_GREEN: LazyLock<String> = LazyLock::new(|| theme_fg(&HERDR_THEME, "green", "32"));
pub static COLOR_YELLOW: LazyLock<String> = LazyLock::new(|| theme_fg(&HERDR_THEME, "yellow", "33"));
pub static COLOR_BLUE: LazyLock<String> = LazyLock::new(|| theme_fg(&HERDR_THEME, "blue", "34"));
pub static COLOR_MAGENTA: LazyLock<String> = LazyLock::new(|| theme_fg(&HERDR_THEME, "mauve", "35"));
pub static COLOR_CYAN: LazyLock<String> = LazyLock::new(|| theme_fg(&HERDR_THEME, "teal", "36"));

pub static SGR_RED: LazyLock<String> = LazyLock::new(|| format!("\x1b[{}m", *COLOR_RED));
pub static SGR_GREEN: LazyLock<String> = LazyLock::new(|| format!("\x1b[{}m", *COLOR_GREEN));
pub static SGR_YELLOW: LazyLock<String> = LazyLock::new(|| format!("\x1b[{}m", *COLOR_YELLOW));
pub static SGR_MAGENTA: LazyLock<String> = LazyLock::new(|| format!("\x1b[{}m", *COLOR_MAGENTA));
pub static SGR_CYAN: LazyLock<String> = LazyLock::new(|| format!("\x1b[{}m", *COLOR_CYAN));

// Text a step and two steps quieter than the body text (the app's contentSecondary and
// contentTertiary). Dim where the theme has no color for them.
pub static SECONDARY_STYLE: LazyLock<String> =
    LazyLock::new(|| theme_style(&HERDR_THEME, "subtext0", false, ""));
pub static TERTIARY_STYLE: LazyLock<String> =
    LazyLock::new(|| theme_style(&HERDR_THEME, "overlay1", false, SGR_DIM));

// The rows of a list: the selected one where the list has the keys, and where it doesn't
// (another column has them). Herdr's own selection colors, or reversed and dim reversed.
pub static SELECTED_ROW_STYLE: LazyLock<String> =
    LazyLock::new(|| theme_style(&HERDR_THEME, "selection_bg", true, SGR_REV));
pub static INACTIVE_ROW_STYLE: LazyLock<String> =
    LazyLock::new(|| theme_style(&HERDR_THEME, "active_row_bg", true, &format!("{SGR_DIM}{SGR_REV}")));

/// on_row draws a list row on a background style: the style comes back after every reset inside
/// the row, and the row is filled out to w cells.
pub fn on_row(row: &str, style: &str, w: i64) -> String {
    let fill = " ".repeat((w - cell_width(&strip_sgr(row))).max(0) as usize);
    format!("{style}{}{fill}{SGR_RESET}", row.replace(SGR_RESET, &format!("{SGR_RESET}{style}")))
}

/// TOGGLE_CELLS is the width of a switch.
pub const TOGGLE_CELLS: i64 = 5;

/// toggle_switch draws an on/off switch: the knob at the right on the accent green when on, at
/// the left on grey when off. Inactive (it can't be changed now) draws it grey either way.
pub fn toggle_switch(on: bool, inactive: bool) -> String {
    toggle_switch_in(&HERDR_THEME, &COLOR_GREEN, on, inactive)
}

/// toggle_switch_in is toggle_switch in a theme whose green is color_green.
fn toggle_switch_in(theme: &HashMap<String, String>, color_green: &str, on: bool, inactive: bool) -> String {
    let (mut track, mut knob) = (
        theme_style(theme, "surface1", true, "\x1b[100m"),
        theme_style(theme, "overlay1", false, "\x1b[37m"),
    );
    if on && !inactive {
        (track, knob) =
            (format!("\x1b[{}m", color_bg(color_green)), theme_style(theme, "panel_bg", false, "\x1b[30m"));
    }
    if on {
        return format!("{track}{knob}{SGR_BOLD}   ● {SGR_RESET}");
    }
    format!("{track}{knob} ●   {SGR_RESET}")
}

/// color_bg turns foreground SGR parameters (a palette code or 38;2;r;g;b) into the background
/// ones.
pub fn color_bg(fg: &str) -> String {
    if let Some(rest) = fg.strip_prefix("38;") {
        return format!("48;{rest}");
    }
    if let Ok(n) = fg.parse::<i64>()
        && ((30..=37).contains(&n) || (90..=97).contains(&n))
    {
        return (n + 10).to_string();
    }
    fg.to_string()
}

/// fit pads or truncates s (plain text, no escapes) to exactly w display cells.
pub fn fit(s: &str, w: i64) -> String {
    if w <= 0 {
        return String::new();
    }
    let c = clip(s, w);
    let pad = (w - cell_width(&c)).max(0) as usize;
    c + &" ".repeat(pad)
}

/// clip truncates s (plain text, no escapes) to at most w display cells, ending in "…" when cut.
pub fn clip(s: &str, w: i64) -> String {
    if w <= 0 {
        return String::new();
    }
    if cell_width(s) <= w {
        return s.to_string();
    }
    let mut b = String::new();
    let (mut used, mut prev) = (0, 0);
    for r in s.chars() {
        let rw = width_after(r, prev);
        if used + rw > w - 1 {
            break;
        }
        b.push(r);
        used += rw;
        prev = rune_width(r);
    }
    b.push('…');
    b
}

/// cell_width is s's width in terminal cells.
pub fn cell_width(s: &str) -> i64 {
    let (mut n, mut prev) = (0, 0);
    for r in s.chars() {
        n += width_after(r, prev);
        prev = rune_width(r);
    }
    n
}

/// width_after is r's width given the previous rune's: U+FE0F after a narrow rune asks for emoji
/// presentation, which takes a second cell.
pub fn width_after(r: char, prev: i64) -> i64 {
    if r == '\u{FE0F}' && prev == 1 {
        return 1;
    }
    rune_width(r)
}

/// rune_width is a conservative cell width: 0 for combining marks and zero-width joiners, 2 for
/// East Asian wide/fullwidth ranges and emoji, 1 otherwise.
pub fn rune_width(r: char) -> i64 {
    let n = r as u32;
    if (0x0300..=0x036F).contains(&n)
        || (0x200B..=0x200F).contains(&n)
        || (0xFE00..=0xFE0F).contains(&n)
        || n == 0x20E3
    {
        return 0;
    }
    if (0x1100..=0x115F).contains(&n)
        || (0x2E80..=0x303E).contains(&n)
        || (0x3041..=0x33FF).contains(&n)
        || (0x3400..=0x4DBF).contains(&n)
        || (0x4E00..=0x9FFF).contains(&n)
        || (0xA000..=0xA4CF).contains(&n)
        || (0xAC00..=0xD7A3).contains(&n)
        || (0xF900..=0xFAFF).contains(&n)
        || (0xFE30..=0xFE4F).contains(&n)
        || (0xFF00..=0xFF60).contains(&n)
        || (0xFFE0..=0xFFE6).contains(&n)
        || (0x1F300..=0x1F64F).contains(&n)
        || (0x1F900..=0x1F9FF).contains(&n)
        || (0x1F680..=0x1F6FF).contains(&n)
        || (0x1FA70..=0x1FAFF).contains(&n)
        || (0x1F7E0..=0x1F7EB).contains(&n)
        || n == 0x1F004
        || n == 0x1F0CF
        || n == 0x1F18E
        || (0x1F191..=0x1F19A).contains(&n)
        || (0x1F200..=0x1F251).contains(&n)
        || (0x20000..=0x3FFFD).contains(&n)
    {
        return 2;
    }
    if emoji_presentation(r) {
        return 2;
    }
    1
}

/// emoji_presentation reports the BMP symbols that render as emoji (two cells) by default. The
/// rest of U+2600–27BF (✓ ✗ ★ ❯ ➜) are text symbols, one cell.
pub fn emoji_presentation(r: char) -> bool {
    matches!(
        r as u32,
        0x231A
            | 0x231B
            | 0x23E9..=0x23EC
            | 0x23F0
            | 0x23F3
            | 0x25FD
            | 0x25FE
            | 0x2614
            | 0x2615
            | 0x2648..=0x2653
            | 0x267F
            | 0x2693
            | 0x26A1
            | 0x26AA
            | 0x26AB
            | 0x26BD
            | 0x26BE
            | 0x26C4
            | 0x26C5
            | 0x26CE
            | 0x26D4
            | 0x26EA
            | 0x26F2
            | 0x26F3
            | 0x26F5
            | 0x26FA
            | 0x26FD
            | 0x2705
            | 0x270A
            | 0x270B
            | 0x2728
            | 0x274C
            | 0x274E
            | 0x2753..=0x2755
            | 0x2757
            | 0x2795..=0x2797
            | 0x27B0
            | 0x27BF
            | 0x2B1B
            | 0x2B1C
            | 0x2B50
            | 0x2B55
    )
}

/// sanitize makes device text safe to draw: tabs become spaces, and escape sequences, other C0
/// controls, DEL and C1 controls are removed, so a log line can't move the cursor or restyle
/// the pane.
pub fn sanitize(s: &str) -> String {
    if !needs_sanitize(s) {
        return s.to_string();
    }
    let mut b = String::new();
    let rs: Vec<char> = s.chars().collect();
    let mut i: i64 = 0;
    while let Some(&r) = rs.get(i as usize) {
        let c = r as u32;
        if r == '\t' {
            b.push_str("    ");
        } else if c == 0x1b {
            i = skip_escape(&rs, i);
        } else if c < 0x20 || c == 0x7f || (0x80..=0x9f).contains(&c) || is_bidi_control(r) {
        } else {
            b.push(r);
        }
        i += 1;
    }
    b
}

pub fn needs_sanitize(s: &str) -> bool {
    s.chars().any(|r| {
        let c = r as u32;
        c < 0x20 || c == 0x7f || (0x80..=0x9f).contains(&c) || is_bidi_control(r)
    })
}

/// is_bidi_control is the direction marks, embeddings, overrides and isolates: text from a device
/// or a log could use them to reorder how its row reads.
pub fn is_bidi_control(r: char) -> bool {
    let r = r as u32;
    r == 0x061c
        || r == 0x200e
        || r == 0x200f
        || (0x202a..=0x202e).contains(&r)
        || (0x2066..=0x2069).contains(&r)
}

/// skip_escape returns the index of the last rune of the escape sequence starting at rs[i] (ESC):
/// CSI (ESC [ parameter/intermediate bytes, then a final byte), OSC (ESC ] … BEL or ESC \),
/// ESC with intermediates plus a final byte (ESC ( B), or ESC plus one rune. A malformed CSI
/// ends at the first byte that can't belong to it, so the text after it survives.
pub fn skip_escape(rs: &[char], i: i64) -> i64 {
    let n = rs.len() as i64;
    // The code point at j, for 0 <= j < n.
    let at = |j: i64| -> u32 { usize::try_from(j).ok().and_then(|j| rs.get(j)).map_or(0, |&c| c as u32) };
    if i + 1 >= n {
        return i;
    }
    match at(i + 1) {
        0x5b => {
            // '['
            let mut j = i + 2;
            while j < n && (0x20..=0x3f).contains(&at(j)) {
                j += 1;
            }
            if j < n && (0x40..=0x7e).contains(&at(j)) {
                return j;
            }
            return j - 1;
        }
        0x5d => {
            // ']'
            for j in i + 2..n {
                if at(j) == 0x07 {
                    return j;
                }
                if at(j) == 0x1b && j + 1 < n && at(j + 1) == u32::from('\\') {
                    return j + 1;
                }
            }
            return n - 1;
        }
        _ => {}
    }
    if (0x20..=0x2f).contains(&at(i + 1)) {
        let mut j = i + 1;
        while j < n && (0x20..=0x2f).contains(&at(j)) {
            j += 1;
        }
        if j < n && (0x30..=0x7e).contains(&at(j)) {
            return j;
        }
        return j - 1;
    }
    i + 1
}

/// read_raw_keys forwards keypresses, one per send: a key, an escape sequence (arrows, a mouse
/// report), or a pasted run of text. It returns, dropping out, when stdin ends (Go closes the
/// channel).
pub fn read_raw_keys(out: Sender<Vec<u8>>) {
    read_keys(&mut std::io::stdin(), 0, out);
}

/// read_keys is read_raw_keys reading from input, whose descriptor is fd.
fn read_keys(input: &mut impl Read, fd: i32, out: Sender<Vec<u8>>) {
    let mut buf = [0u8; 256];
    let mut pending: Vec<u8> = Vec::new();
    loop {
        let n = match input.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            // A non-blocking stdin: wait for input, as Go's poller does, instead of ending.
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if !wait_fd(fd, POLLIN) {
                    return;
                }
                continue;
            }
            Err(_) => return,
        };
        pending.extend_from_slice(buf.get(..n).unwrap_or(&[]));
        let (keys, rest) = split_input(&pending);
        pending = rest;
        for k in keys {
            if out.send(k).is_err() {
                return;
            }
        }
    }
}

/// split_input cuts terminal input into keys and returns the unfinished tail to prepend to the
/// next read: an escape sequence or a UTF-8 character can arrive split across reads, and several
/// keys can arrive in one. A short run of text is one key per character, so repeated keys each
/// count; a long one (a paste) stays whole.
pub fn split_input(input: &[u8]) -> (Vec<Vec<u8>>, Vec<u8>) {
    let mut keys: Vec<Vec<u8>> = Vec::new();
    let mut rest: Vec<u8> = Vec::new();
    let n = input.len();
    let mut i = 0;
    while i < n {
        if input[i] != 0x1b {
            let mut j = i;
            while j < n && input[j] != 0x1b {
                j += 1;
            }
            let mut run = &input[i..j];
            if j == n {
                // hold back a character still missing bytes
                let mut cut = 1;
                while cut <= 3 && cut <= run.len() {
                    let tail = &run[run.len() - cut..];
                    if utf8_rune_start(tail[0]) {
                        if !utf8_full_rune(tail) {
                            rest = tail.to_vec();
                            run = &run[..run.len() - cut];
                        }
                        break;
                    }
                    cut += 1;
                }
            }
            if utf8_rune_count(run) > 8 {
                keys.push(run.to_vec());
            } else {
                while !run.is_empty() {
                    let (_, size) = utf8_decode_rune(run);
                    let size = size.clamp(1, run.len());
                    keys.push(run[..size].to_vec());
                    run = &run[size..];
                }
            }
            i = j;
            continue;
        }
        if i + 1 == n {
            // Esc pressed on its own
            keys.push(input[i..].to_vec());
            i = n;
        } else if input[i + 1] == b'[' {
            let mut j = i + 2;
            while j < n && (0x20..=0x3f).contains(&input[j]) {
                j += 1;
            }
            if j == n {
                if n - i > 32 {
                    // not a sequence this pane knows: drop it
                    return (keys, Vec::new());
                }
                return (keys, input[i..].to_vec());
            }
            keys.push(input[i..=j].to_vec());
            i = j + 1;
        } else if input[i + 1] == b'O' && i + 2 < n {
            // SS3: arrows in application mode
            keys.push(input[i..i + 3].to_vec());
            i += 3;
        } else {
            keys.push(input[i..i + 2].to_vec());
            i += 2;
        }
    }
    (keys, rest)
}

// Go's unicode/utf8 on bytes, which the key reader and the editors decode with: an invalid or
// cut encoding is one byte, read as U+FFFD.

/// utf8_decode_rune is utf8.DecodeRune: the first character of p and its length in bytes;
/// (U+FFFD, 1) for an invalid encoding and (U+FFFD, 0) for no bytes.
pub fn utf8_decode_rune(p: &[u8]) -> (char, usize) {
    if p.is_empty() {
        return ('\u{FFFD}', 0);
    }
    let head = &p[..p.len().min(4)];
    let valid = match std::str::from_utf8(head) {
        Ok(s) => s,
        Err(e) => std::str::from_utf8(&head[..e.valid_up_to()]).unwrap_or(""),
    };
    match valid.chars().next() {
        Some(c) => (c, c.len_utf8()),
        None => ('\u{FFFD}', 1),
    }
}

/// utf8_rune_count is utf8.RuneCount: the characters in p, an invalid byte counting as one.
pub fn utf8_rune_count(mut p: &[u8]) -> i64 {
    let mut n = 0;
    while !p.is_empty() {
        let (_, size) = utf8_decode_rune(p);
        p = &p[size.clamp(1, p.len())..];
        n += 1;
    }
    n
}

/// utf8_rune_start is utf8.RuneStart: b can begin an encoding (it is not a continuation byte).
pub fn utf8_rune_start(b: u8) -> bool {
    b & 0xC0 != 0x80
}

/// utf8_full_rune is utf8.FullRune: p begins with a whole encoding of a character. An invalid
/// encoding counts as whole, since it decodes as one byte.
pub fn utf8_full_rune(p: &[u8]) -> bool {
    let Some(&b0) = p.first() else { return false };
    // The length the first byte announces, and the range its second byte must be in.
    let (size, lo, hi) = match b0 {
        0x00..=0x7F => return true,
        0x80..=0xC1 | 0xF5..=0xFF => return true,
        0xC2..=0xDF => (2, 0x80, 0xBF),
        0xE0 => (3, 0xA0, 0xBF),
        0xED => (3, 0x80, 0x9F),
        0xE1..=0xEF => (3, 0x80, 0xBF),
        0xF0 => (4, 0x90, 0xBF),
        0xF4 => (4, 0x80, 0x8F),
        0xF1..=0xF3 => (4, 0x80, 0xBF),
    };
    if p.len() >= size {
        return true;
    }
    // Must be short or invalid.
    if let Some(&b1) = p.get(1)
        && !(lo..=hi).contains(&b1)
    {
        return true;
    }
    if let Some(&b2) = p.get(2)
        && !(0x80..=0xBF).contains(&b2)
    {
        return true;
    }
    false
}

// Mouse reporting (button presses, drags and the wheel, SGR coordinates). It is on for the whole
// pane or not at all, and while it is on the terminal sends the mouse to the pane instead of
// selecting text, so a pane that wants clicks draws and copies its own selection.
pub const MOUSE_ON: &str = "\x1b[?1002h\x1b[?1006h";
pub const MOUSE_OFF: &str = "\x1b[?1006l\x1b[?1002l";

// modifyOtherKeys level 1, on for the life of the raw terminal: the terminal reports Shift+Enter
// apart from Enter (is_shift_enter). Level 1 leaves Ctrl+letter and the other keys the panes read
// as they were.
pub const MODIFY_KEYS_ON: &str = "\x1b[>4;1m";
pub const MODIFY_KEYS_OFF: &str = "\x1b[>4m";

/// MOUSE_DRAG is set in a report's button while the pointer moves with a button held.
pub const MOUSE_DRAG: i64 = 32;

/// SGR_PATTERN is Go's sgrPattern, the styles strip_sgr removes. strip_sgr matches it by hand.
pub const SGR_PATTERN: &str = r"\x1b\[[0-9;]*m";

/// strip_sgr removes the styles from a drawn row, leaving the text on screen.
pub fn strip_sgr(s: &str) -> String {
    if !s.contains('\x1b') {
        return s.to_string();
    }
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut copied = 0;
    let mut i = 0;
    while i < b.len() {
        if b[i] == 0x1b && b.get(i + 1) == Some(&b'[') {
            let mut j = i + 2;
            while j < b.len() && (b[j].is_ascii_digit() || b[j] == b';') {
                j += 1;
            }
            if b.get(j) == Some(&b'm') {
                // ESC and 'm' are ASCII, so both ends are character boundaries.
                out.push_str(s.get(copied..i).unwrap_or(""));
                i = j + 1;
                copied = i;
                continue;
            }
        }
        i += 1;
    }
    out.push_str(s.get(copied..).unwrap_or(""));
    out
}

/// MouseEvent is one SGR mouse report: ESC [ < button ; column ; row, then M (press) or m
/// (release).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MouseEvent {
    /// 0 left, 1 middle, 2 right; 64 wheel up, 65 wheel down
    pub button: i64,
    /// 1-based cell
    pub x: i64,
    pub y: i64,
    pub press: bool,
}

pub fn parse_mouse(k: &[u8]) -> Option<MouseEvent> {
    if k.len() < 6 || k[0] != 0x1b || k[1] != b'[' || k[2] != b'<' {
        return None;
    }
    let final_ = k[k.len() - 1];
    let body = String::from_utf8_lossy(&k[3..k.len() - 1]);
    let parts: Vec<&str> = body.split(';').collect();
    if parts.len() != 3 || (final_ != b'M' && final_ != b'm') {
        return None;
    }
    let mut n = [0i64; 3];
    for (slot, part) in n.iter_mut().zip(&parts) {
        *slot = part.parse::<i64>().ok()?;
    }
    Some(MouseEvent { button: n[0], x: n[1], y: n[2], press: final_ == b'M' })
}

pub fn is_up(k: &[u8]) -> bool {
    (k.len() >= 3 && k[0] == 0x1b && k[1] == b'[' && k[2] == b'A') || (k.len() == 1 && k[0] == b'k')
}

pub fn is_down(k: &[u8]) -> bool {
    (k.len() >= 3 && k[0] == 0x1b && k[1] == b'[' && k[2] == b'B') || (k.len() == 1 && k[0] == b'j')
}

// The expected values below were printed by the Go plugin (term.go and unicode/utf8) for the same
// inputs, so these tests pin the port to Go's behavior.
#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" {
        fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    }

    // Go 1.27 catches and drops SIGUSR1, SIGUSR2 and SIGALRM: `kill -USR1` leaves the process
    // running. Without the handlers the test process would end here.
    #[test]
    fn go_ignored_signals_leave_the_process_running() {
        unsafe extern "C" {
            fn raise(sig: i32) -> i32;
        }
        use signal_hook::consts::{SIGALRM, SIGUSR1, SIGUSR2, SIGVTALRM, SIGXCPU};
        drop_go_ignored_signals();
        for sig in [SIGUSR1, SIGUSR2, SIGALRM, SIGVTALRM, SIGXCPU] {
            // SAFETY: raise takes a plain signal number, and a handler is installed for it.
            assert_eq!(unsafe { raise(sig) }, 0);
        }
    }

    #[cfg(target_os = "macos")]
    const O_NONBLOCK: i32 = 0x4;
    #[cfg(not(target_os = "macos"))]
    const O_NONBLOCK: i32 = 0x800;

    /// set_nonblocking sets O_NONBLOCK on fd, as a program sharing the pane's tty can leave it.
    fn set_nonblocking(fd: i32) {
        const F_GETFL: i32 = 3;
        const F_SETFL: i32 = 4;
        // SAFETY: fd is an open pipe end owned by the test.
        unsafe {
            let flags = fcntl(fd, F_GETFL);
            assert!(flags >= 0 && fcntl(fd, F_SETFL, flags | O_NONBLOCK) == 0);
        }
    }

    // Go reads a non-blocking stdin through its poller, so the pane waits for keys instead of
    // ending on EAGAIN.
    #[test]
    fn keys_from_a_non_blocking_input_wait_for_data() {
        use std::os::fd::AsRawFd;
        let (mut reader, mut writer) = std::io::pipe().unwrap();
        set_nonblocking(reader.as_raw_fd());
        let (tx, rx) = crossbeam_channel::unbounded();
        let fd = reader.as_raw_fd();
        let t = thread::spawn(move || read_keys(&mut reader, fd, tx));
        thread::sleep(Duration::from_millis(100));
        writer.write_all(b"q").unwrap();
        drop(writer);
        t.join().unwrap();
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), vec![b"q".to_vec()]);
    }

    /// A write to a closed pipe on stdout ends the process with SIGPIPE and no message, as
    /// Go's runtime does, where std's println! panicked with exit 101. The write runs in a child
    /// copy of this test binary whose fd 1 is a pipe with no reader.
    #[test]
    fn a_closed_stdout_pipe_ends_with_sigpipe() {
        use std::os::fd::AsRawFd;
        use std::os::unix::process::ExitStatusExt;
        const CHILD: &str = "JACA_SIGPIPE_CHILD";
        if std::env::var_os(CHILD).is_some() {
            unsafe extern "C" {
                fn dup2(from: i32, to: i32) -> i32;
            }
            let (reader, writer) = std::io::pipe().unwrap();
            drop(reader);
            // SAFETY: both are open descriptors of this process.
            assert_eq!(unsafe { dup2(writer.as_raw_fd(), 1) }, 1);
            go_print_std(1, "Killed 1\n");
            std::process::exit(0);
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "term::tests::a_closed_stdout_pipe_ends_with_sigpipe", "--test-threads=1"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert_eq!(out.status.signal(), Some(13), "{:?}", out.status);
        assert!(!String::from_utf8_lossy(&out.stderr).contains("panicked"));
    }

    // Go's Write on a non-blocking descriptor waits and writes the whole frame.
    #[test]
    fn a_frame_to_a_non_blocking_output_is_written_whole() {
        use std::os::fd::AsRawFd;
        let (mut reader, writer) = std::io::pipe().unwrap();
        set_nonblocking(writer.as_raw_fd());
        let data: Vec<u8> = (0..1 << 20).map(|i| (i % 251) as u8).collect();
        let want = data.clone();
        let t = thread::spawn(move || {
            write_fd_all(writer.as_raw_fd(), &data);
            drop(writer);
        });
        let mut got = Vec::new();
        reader.read_to_end(&mut got).unwrap();
        t.join().unwrap();
        assert_eq!(got.len(), want.len());
        assert!(got == want);
    }

    #[test]
    fn rune_width_matches_go_for_every_code_point() {
        for (i, &(start, w)) in RUNE_WIDTH_RUNS.iter().enumerate() {
            let end = RUNE_WIDTH_RUNS.get(i + 1).map_or(0x10FFFF, |&(next, _)| next - 1);
            for c in start..=end {
                if let Some(r) = char::from_u32(c) {
                    assert_eq!(rune_width(r), w, "rune_width(U+{c:04X})");
                }
            }
        }
    }

    #[test]
    fn cell_width_matches_go() {
        for &(s, w) in CELL_WIDTHS {
            assert_eq!(cell_width(s), w, "cell_width({s:?})");
        }
    }

    #[test]
    fn clip_and_fit_match_go() {
        for &(s, w, clipped, fitted) in CLIPS {
            assert_eq!(clip(s, w), clipped, "clip({s:?}, {w})");
            assert_eq!(fit(s, w), fitted, "fit({s:?}, {w})");
        }
    }

    #[test]
    fn sanitize_matches_go() {
        for &(s, want) in SANITIZED {
            assert_eq!(sanitize(s), want, "sanitize({s:?})");
            assert_eq!(needs_sanitize(s), sanitize(s) != s, "needs_sanitize({s:?})");
        }
    }

    #[test]
    fn skip_escape_matches_go() {
        for &(s, i, j) in SKIPS {
            let rs: Vec<char> = s.chars().collect();
            assert_eq!(skip_escape(&rs, i), j, "skip_escape({s:?}, {i})");
        }
    }

    #[test]
    fn split_input_matches_go() {
        for &(chunks, keys, pending) in SPLITS {
            // As read_raw_keys does: each read is appended to what the last one left.
            let mut got: Vec<Vec<u8>> = Vec::new();
            let mut rest: Vec<u8> = Vec::new();
            for chunk in chunks {
                rest.extend_from_slice(chunk);
                let (ks, left) = split_input(&rest);
                got.extend(ks);
                rest = left;
            }
            let want: Vec<Vec<u8>> = keys.iter().map(|k| k.to_vec()).collect();
            assert_eq!(got, want, "keys of {chunks:?}");
            assert_eq!(rest, pending, "what {chunks:?} leaves");
        }
    }

    #[test]
    fn parse_mouse_matches_go() {
        for &(k, want) in MOUSE {
            let got = parse_mouse(k).map(|m| (m.button, m.x, m.y, m.press));
            assert_eq!(got, want, "parse_mouse({k:?})");
        }
    }

    #[test]
    fn up_and_down_match_go() {
        for &(k, up, down) in UPDOWN {
            assert_eq!(is_up(k), up, "is_up({k:?})");
            assert_eq!(is_down(k), down, "is_down({k:?})");
        }
    }

    #[test]
    fn color_bg_matches_go() {
        for &(fg, want) in COLOR_BGS {
            assert_eq!(color_bg(fg), want, "color_bg({fg:?})");
        }
    }

    #[test]
    fn strip_sgr_matches_go() {
        for &(s, want) in STRIPPED {
            assert_eq!(strip_sgr(s), want, "strip_sgr({s:?})");
        }
    }

    #[test]
    fn framed_matches_go() {
        for &(row, style, want) in FRAMED {
            assert_eq!(framed_in(row, style), want, "framed({row:?}) in {style:?}");
        }
        assert_eq!(framed("plain"), "plain");
    }

    #[test]
    fn on_row_matches_go() {
        for &(row, style, w, want) in ON_ROWS {
            assert_eq!(on_row(row, style, w), want, "on_row({row:?}, {style:?}, {w})");
        }
        assert_eq!(on_panel("a\x1b[0mb", 5), on_row("a\x1b[0mb", &PANEL_STYLE, 5));
    }

    #[test]
    fn toggle_switch_matches_go() {
        for &(name, green, on, inactive, want) in TOGGLES {
            let theme = if name == "-" { HashMap::new() } else { resolve_herdr_theme(name, &HashMap::new()) };
            assert_eq!(theme_fg(&theme, "green", "32"), green, "green of {name}");
            assert_eq!(
                toggle_switch_in(&theme, green, on, inactive),
                want,
                "{name} on={on} inactive={inactive}"
            );
        }
    }

    #[test]
    fn paint_rows_writes_what_go_writes() {
        for &(invalidate, rows, want) in PAINTS {
            if invalidate {
                SHOWN_VALID.store(false, Ordering::SeqCst);
            }
            let rows: Vec<String> = rows.iter().map(|r| r.to_string()).collect();
            assert_eq!(rows_update(&rows), want, "paint_rows({rows:?})");
        }
        SHOWN_VALID.store(false, Ordering::SeqCst);
    }

    #[test]
    fn utf8_matches_go() {
        for &(p, r, size, full, count) in DECODES {
            assert_eq!(utf8_decode_rune(p), (r, size), "utf8_decode_rune({p:?})");
            assert_eq!(utf8_full_rune(p), full, "utf8_full_rune({p:?})");
            assert_eq!(utf8_rune_count(p), count, "utf8_rune_count({p:?})");
        }
        let (mut whole, mut sum) = (0u64, 0u64);
        for b0 in 0..=255u8 {
            if utf8_full_rune(&[b0]) {
                whole += 1;
                sum += u64::from(b0);
            }
            for b1 in 0..=255u8 {
                if utf8_full_rune(&[b0, b1]) {
                    whole += 1;
                    sum += u64::from(b0) * 256 + u64::from(b1);
                }
            }
            assert_eq!(utf8_rune_start(b0), !(0x80..=0xBF).contains(&b0), "utf8_rune_start({b0:#x})");
        }
        assert_eq!((whole, sum), FULL_RUNES, "utf8_full_rune over every one- and two-byte prefix");
    }

    #[test]
    fn term_size_is_what_was_put() {
        let saved = term_size();
        put_term_size(8, 100);
        assert_eq!(term_size(), (8, 100));
        put_term_size(saved.0, saved.1);
    }

    #[test]
    fn close_button_is_the_label_in_the_button_style() {
        assert_eq!(close_button(ESC_CLOSE), format!("{}{ESC_CLOSE}{SGR_RESET}", *BUTTON_STYLE));
        assert_eq!(strip_sgr(&close_button(ESC_BACK)), " esc back ");
    }

    #[rustfmt::skip]
    const RUNE_WIDTH_RUNS: &[(u32, i64)] = &[
        (0x0, 1),
        (0x300, 0),
        (0x370, 1),
        (0x1100, 2),
        (0x1160, 1),
        (0x200B, 0),
        (0x2010, 1),
        (0x20E3, 0),
        (0x20E4, 1),
        (0x231A, 2),
        (0x231C, 1),
        (0x23E9, 2),
        (0x23ED, 1),
        (0x23F0, 2),
        (0x23F1, 1),
        (0x23F3, 2),
        (0x23F4, 1),
        (0x25FD, 2),
        (0x25FF, 1),
        (0x2614, 2),
        (0x2616, 1),
        (0x2648, 2),
        (0x2654, 1),
        (0x267F, 2),
        (0x2680, 1),
        (0x2693, 2),
        (0x2694, 1),
        (0x26A1, 2),
        (0x26A2, 1),
        (0x26AA, 2),
        (0x26AC, 1),
        (0x26BD, 2),
        (0x26BF, 1),
        (0x26C4, 2),
        (0x26C6, 1),
        (0x26CE, 2),
        (0x26CF, 1),
        (0x26D4, 2),
        (0x26D5, 1),
        (0x26EA, 2),
        (0x26EB, 1),
        (0x26F2, 2),
        (0x26F4, 1),
        (0x26F5, 2),
        (0x26F6, 1),
        (0x26FA, 2),
        (0x26FB, 1),
        (0x26FD, 2),
        (0x26FE, 1),
        (0x2705, 2),
        (0x2706, 1),
        (0x270A, 2),
        (0x270C, 1),
        (0x2728, 2),
        (0x2729, 1),
        (0x274C, 2),
        (0x274D, 1),
        (0x274E, 2),
        (0x274F, 1),
        (0x2753, 2),
        (0x2756, 1),
        (0x2757, 2),
        (0x2758, 1),
        (0x2795, 2),
        (0x2798, 1),
        (0x27B0, 2),
        (0x27B1, 1),
        (0x27BF, 2),
        (0x27C0, 1),
        (0x2B1B, 2),
        (0x2B1D, 1),
        (0x2B50, 2),
        (0x2B51, 1),
        (0x2B55, 2),
        (0x2B56, 1),
        (0x2E80, 2),
        (0x303F, 1),
        (0x3041, 2),
        (0x4DC0, 1),
        (0x4E00, 2),
        (0xA4D0, 1),
        (0xAC00, 2),
        (0xD7A4, 1),
        (0xF900, 2),
        (0xFB00, 1),
        (0xFE00, 0),
        (0xFE10, 1),
        (0xFE30, 2),
        (0xFE50, 1),
        (0xFF00, 2),
        (0xFF61, 1),
        (0xFFE0, 2),
        (0xFFE7, 1),
        (0x1F004, 2),
        (0x1F005, 1),
        (0x1F0CF, 2),
        (0x1F0D0, 1),
        (0x1F18E, 2),
        (0x1F18F, 1),
        (0x1F191, 2),
        (0x1F19B, 1),
        (0x1F200, 2),
        (0x1F252, 1),
        (0x1F300, 2),
        (0x1F650, 1),
        (0x1F680, 2),
        (0x1F700, 1),
        (0x1F7E0, 2),
        (0x1F7EC, 1),
        (0x1F900, 2),
        (0x1FA00, 1),
        (0x1FA70, 2),
        (0x1FB00, 1),
        (0x20000, 2),
        (0x3FFFE, 1),
    ];

    #[rustfmt::skip]
    const CELL_WIDTHS: &[(&str, i64)] = &[
        ("", 0),
        ("a", 1),
        ("abc", 3),
        ("hello world", 11),
        ("\u{65e5}\u{672c}\u{8a9e}", 6),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 14),
        ("e\u{301}", 1),
        ("cafe\u{301} au lait", 12),
        ("\u{1f44d}", 2),
        ("\u{1f44d}\u{1f3fd}", 4),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", 6),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 7),
        ("\u{2764}\u{fe0f}", 2),
        ("\u{2764}", 1),
        ("\u{2714}\u{fe0f} done", 7),
        ("1\u{fe0f}\u{20e3}", 2),
        ("a\u{200b}b", 2),
        ("\u{2600}\u{fe0e}", 1),
        ("\u{231a}", 2),
        ("\u{231a}\u{fe0f}", 2),
        ("\u{2713} \u{2717} \u{2605} \u{276f} \u{279c}", 9),
        ("\u{ff71}\u{ff72}\u{ff73}", 3),
        ("\u{ff21}\u{ff22}\u{ff23}", 6),
        ("\u{d55c}\u{ad6d}\u{c5b4}", 6),
        ("\u{2026}", 1),
        ("a\u{9}b", 3),
        ("x\u{1}y", 3),
        ("mixed \u{65e5}\u{672c} text \u{1f44d} end", 22),
        ("\u{fe0f}", 0),
        ("a\u{fe0f}", 2),
        ("\u{65e5}\u{fe0f}", 2),
        ("\u{301}start", 5),
        ("\u{1f004}\u{1f0cf}\u{1f18e}\u{1f191}", 8),
        ("\u{20000}\u{20001}", 4),
        ("abc\u{65e5}", 5),
    ];

    #[rustfmt::skip]
    const CLIPS: &[(&str, i64, &str, &str)] = &[
        ("", -1, "", ""),
        ("", 0, "", ""),
        ("", 1, "", " "),
        ("", 2, "", "  "),
        ("", 3, "", "   "),
        ("", 4, "", "    "),
        ("", 5, "", "     "),
        ("", 8, "", "        "),
        ("a", -1, "", ""),
        ("a", 0, "", ""),
        ("a", 1, "a", "a"),
        ("a", 2, "a", "a "),
        ("a", 3, "a", "a  "),
        ("a", 4, "a", "a   "),
        ("a", 5, "a", "a    "),
        ("a", 8, "a", "a       "),
        ("abc", -1, "", ""),
        ("abc", 0, "", ""),
        ("abc", 1, "\u{2026}", "\u{2026}"),
        ("abc", 2, "a\u{2026}", "a\u{2026}"),
        ("abc", 3, "abc", "abc"),
        ("abc", 4, "abc", "abc "),
        ("abc", 5, "abc", "abc  "),
        ("abc", 8, "abc", "abc     "),
        ("hello world", -1, "", ""),
        ("hello world", 0, "", ""),
        ("hello world", 1, "\u{2026}", "\u{2026}"),
        ("hello world", 2, "h\u{2026}", "h\u{2026}"),
        ("hello world", 3, "he\u{2026}", "he\u{2026}"),
        ("hello world", 4, "hel\u{2026}", "hel\u{2026}"),
        ("hello world", 5, "hell\u{2026}", "hell\u{2026}"),
        ("hello world", 8, "hello w\u{2026}", "hello w\u{2026}"),
        ("\u{65e5}\u{672c}\u{8a9e}", -1, "", ""),
        ("\u{65e5}\u{672c}\u{8a9e}", 0, "", ""),
        ("\u{65e5}\u{672c}\u{8a9e}", 1, "\u{2026}", "\u{2026}"),
        ("\u{65e5}\u{672c}\u{8a9e}", 2, "\u{2026}", "\u{2026} "),
        ("\u{65e5}\u{672c}\u{8a9e}", 3, "\u{65e5}\u{2026}", "\u{65e5}\u{2026}"),
        ("\u{65e5}\u{672c}\u{8a9e}", 4, "\u{65e5}\u{2026}", "\u{65e5}\u{2026} "),
        ("\u{65e5}\u{672c}\u{8a9e}", 5, "\u{65e5}\u{672c}\u{2026}", "\u{65e5}\u{672c}\u{2026}"),
        ("\u{65e5}\u{672c}\u{8a9e}", 8, "\u{65e5}\u{672c}\u{8a9e}", "\u{65e5}\u{672c}\u{8a9e}  "),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", -1, "", ""),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 0, "", ""),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 1, "\u{2026}", "\u{2026}"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 2, "\u{2026}", "\u{2026} "),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 3, "\u{65e5}\u{2026}", "\u{65e5}\u{2026}"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 4, "\u{65e5}\u{2026}", "\u{65e5}\u{2026} "),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 5, "\u{65e5}\u{672c}\u{2026}", "\u{65e5}\u{672c}\u{2026}"),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 8, "\u{65e5}\u{672c}\u{8a9e}\u{2026}", "\u{65e5}\u{672c}\u{8a9e}\u{2026} "),
        ("e\u{301}", -1, "", ""),
        ("e\u{301}", 0, "", ""),
        ("e\u{301}", 1, "e\u{301}", "e\u{301}"),
        ("e\u{301}", 2, "e\u{301}", "e\u{301} "),
        ("e\u{301}", 3, "e\u{301}", "e\u{301}  "),
        ("e\u{301}", 4, "e\u{301}", "e\u{301}   "),
        ("e\u{301}", 5, "e\u{301}", "e\u{301}    "),
        ("e\u{301}", 8, "e\u{301}", "e\u{301}       "),
        ("cafe\u{301} au lait", -1, "", ""),
        ("cafe\u{301} au lait", 0, "", ""),
        ("cafe\u{301} au lait", 1, "\u{2026}", "\u{2026}"),
        ("cafe\u{301} au lait", 2, "c\u{2026}", "c\u{2026}"),
        ("cafe\u{301} au lait", 3, "ca\u{2026}", "ca\u{2026}"),
        ("cafe\u{301} au lait", 4, "caf\u{2026}", "caf\u{2026}"),
        ("cafe\u{301} au lait", 5, "cafe\u{301}\u{2026}", "cafe\u{301}\u{2026}"),
        ("cafe\u{301} au lait", 8, "cafe\u{301} au\u{2026}", "cafe\u{301} au\u{2026}"),
        ("\u{1f44d}", -1, "", ""),
        ("\u{1f44d}", 0, "", ""),
        ("\u{1f44d}", 1, "\u{2026}", "\u{2026}"),
        ("\u{1f44d}", 2, "\u{1f44d}", "\u{1f44d}"),
        ("\u{1f44d}", 3, "\u{1f44d}", "\u{1f44d} "),
        ("\u{1f44d}", 4, "\u{1f44d}", "\u{1f44d}  "),
        ("\u{1f44d}", 5, "\u{1f44d}", "\u{1f44d}   "),
        ("\u{1f44d}", 8, "\u{1f44d}", "\u{1f44d}      "),
        ("\u{1f44d}\u{1f3fd}", -1, "", ""),
        ("\u{1f44d}\u{1f3fd}", 0, "", ""),
        ("\u{1f44d}\u{1f3fd}", 1, "\u{2026}", "\u{2026}"),
        ("\u{1f44d}\u{1f3fd}", 2, "\u{2026}", "\u{2026} "),
        ("\u{1f44d}\u{1f3fd}", 3, "\u{1f44d}\u{2026}", "\u{1f44d}\u{2026}"),
        ("\u{1f44d}\u{1f3fd}", 4, "\u{1f44d}\u{1f3fd}", "\u{1f44d}\u{1f3fd}"),
        ("\u{1f44d}\u{1f3fd}", 5, "\u{1f44d}\u{1f3fd}", "\u{1f44d}\u{1f3fd} "),
        ("\u{1f44d}\u{1f3fd}", 8, "\u{1f44d}\u{1f3fd}", "\u{1f44d}\u{1f3fd}    "),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", -1, "", ""),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", 0, "", ""),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", 1, "\u{2026}", "\u{2026}"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", 2, "\u{2026}", "\u{2026} "),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", 3, "\u{1f468}\u{200d}\u{2026}", "\u{1f468}\u{200d}\u{2026}"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", 4, "\u{1f468}\u{200d}\u{2026}", "\u{1f468}\u{200d}\u{2026} "),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", 5, "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{2026}", "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{2026}"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", 8, "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}  "),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", -1, "", ""),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 0, "", ""),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 1, "\u{2026}", "\u{2026}"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 2, "\u{2026}", "\u{2026} "),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 3, "\u{1f468}\u{200d}\u{2026}", "\u{1f468}\u{200d}\u{2026}"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 4, "\u{1f468}\u{200d}\u{2026}", "\u{1f468}\u{200d}\u{2026} "),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 5, "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{2026}", "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{2026}"),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", 8, "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x", "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x "),
        ("\u{2764}\u{fe0f}", -1, "", ""),
        ("\u{2764}\u{fe0f}", 0, "", ""),
        ("\u{2764}\u{fe0f}", 1, "\u{2026}", "\u{2026}"),
        ("\u{2764}\u{fe0f}", 2, "\u{2764}\u{fe0f}", "\u{2764}\u{fe0f}"),
        ("\u{2764}\u{fe0f}", 3, "\u{2764}\u{fe0f}", "\u{2764}\u{fe0f} "),
        ("\u{2764}\u{fe0f}", 4, "\u{2764}\u{fe0f}", "\u{2764}\u{fe0f}  "),
        ("\u{2764}\u{fe0f}", 5, "\u{2764}\u{fe0f}", "\u{2764}\u{fe0f}   "),
        ("\u{2764}\u{fe0f}", 8, "\u{2764}\u{fe0f}", "\u{2764}\u{fe0f}      "),
        ("\u{2764}", -1, "", ""),
        ("\u{2764}", 0, "", ""),
        ("\u{2764}", 1, "\u{2764}", "\u{2764}"),
        ("\u{2764}", 2, "\u{2764}", "\u{2764} "),
        ("\u{2764}", 3, "\u{2764}", "\u{2764}  "),
        ("\u{2764}", 4, "\u{2764}", "\u{2764}   "),
        ("\u{2764}", 5, "\u{2764}", "\u{2764}    "),
        ("\u{2764}", 8, "\u{2764}", "\u{2764}       "),
        ("\u{2714}\u{fe0f} done", -1, "", ""),
        ("\u{2714}\u{fe0f} done", 0, "", ""),
        ("\u{2714}\u{fe0f} done", 1, "\u{2026}", "\u{2026}"),
        ("\u{2714}\u{fe0f} done", 2, "\u{2714}\u{2026}", "\u{2714}\u{2026}"),
        ("\u{2714}\u{fe0f} done", 3, "\u{2714}\u{fe0f}\u{2026}", "\u{2714}\u{fe0f}\u{2026}"),
        ("\u{2714}\u{fe0f} done", 4, "\u{2714}\u{fe0f} \u{2026}", "\u{2714}\u{fe0f} \u{2026}"),
        ("\u{2714}\u{fe0f} done", 5, "\u{2714}\u{fe0f} d\u{2026}", "\u{2714}\u{fe0f} d\u{2026}"),
        ("\u{2714}\u{fe0f} done", 8, "\u{2714}\u{fe0f} done", "\u{2714}\u{fe0f} done "),
        ("1\u{fe0f}\u{20e3}", -1, "", ""),
        ("1\u{fe0f}\u{20e3}", 0, "", ""),
        ("1\u{fe0f}\u{20e3}", 1, "\u{2026}", "\u{2026}"),
        ("1\u{fe0f}\u{20e3}", 2, "1\u{fe0f}\u{20e3}", "1\u{fe0f}\u{20e3}"),
        ("1\u{fe0f}\u{20e3}", 3, "1\u{fe0f}\u{20e3}", "1\u{fe0f}\u{20e3} "),
        ("1\u{fe0f}\u{20e3}", 4, "1\u{fe0f}\u{20e3}", "1\u{fe0f}\u{20e3}  "),
        ("1\u{fe0f}\u{20e3}", 5, "1\u{fe0f}\u{20e3}", "1\u{fe0f}\u{20e3}   "),
        ("1\u{fe0f}\u{20e3}", 8, "1\u{fe0f}\u{20e3}", "1\u{fe0f}\u{20e3}      "),
        ("a\u{200b}b", -1, "", ""),
        ("a\u{200b}b", 0, "", ""),
        ("a\u{200b}b", 1, "\u{2026}", "\u{2026}"),
        ("a\u{200b}b", 2, "a\u{200b}b", "a\u{200b}b"),
        ("a\u{200b}b", 3, "a\u{200b}b", "a\u{200b}b "),
        ("a\u{200b}b", 4, "a\u{200b}b", "a\u{200b}b  "),
        ("a\u{200b}b", 5, "a\u{200b}b", "a\u{200b}b   "),
        ("a\u{200b}b", 8, "a\u{200b}b", "a\u{200b}b      "),
        ("\u{2600}\u{fe0e}", -1, "", ""),
        ("\u{2600}\u{fe0e}", 0, "", ""),
        ("\u{2600}\u{fe0e}", 1, "\u{2600}\u{fe0e}", "\u{2600}\u{fe0e}"),
        ("\u{2600}\u{fe0e}", 2, "\u{2600}\u{fe0e}", "\u{2600}\u{fe0e} "),
        ("\u{2600}\u{fe0e}", 3, "\u{2600}\u{fe0e}", "\u{2600}\u{fe0e}  "),
        ("\u{2600}\u{fe0e}", 4, "\u{2600}\u{fe0e}", "\u{2600}\u{fe0e}   "),
        ("\u{2600}\u{fe0e}", 5, "\u{2600}\u{fe0e}", "\u{2600}\u{fe0e}    "),
        ("\u{2600}\u{fe0e}", 8, "\u{2600}\u{fe0e}", "\u{2600}\u{fe0e}       "),
        ("\u{231a}", -1, "", ""),
        ("\u{231a}", 0, "", ""),
        ("\u{231a}", 1, "\u{2026}", "\u{2026}"),
        ("\u{231a}", 2, "\u{231a}", "\u{231a}"),
        ("\u{231a}", 3, "\u{231a}", "\u{231a} "),
        ("\u{231a}", 4, "\u{231a}", "\u{231a}  "),
        ("\u{231a}", 5, "\u{231a}", "\u{231a}   "),
        ("\u{231a}", 8, "\u{231a}", "\u{231a}      "),
        ("\u{231a}\u{fe0f}", -1, "", ""),
        ("\u{231a}\u{fe0f}", 0, "", ""),
        ("\u{231a}\u{fe0f}", 1, "\u{2026}", "\u{2026}"),
        ("\u{231a}\u{fe0f}", 2, "\u{231a}\u{fe0f}", "\u{231a}\u{fe0f}"),
        ("\u{231a}\u{fe0f}", 3, "\u{231a}\u{fe0f}", "\u{231a}\u{fe0f} "),
        ("\u{231a}\u{fe0f}", 4, "\u{231a}\u{fe0f}", "\u{231a}\u{fe0f}  "),
        ("\u{231a}\u{fe0f}", 5, "\u{231a}\u{fe0f}", "\u{231a}\u{fe0f}   "),
        ("\u{231a}\u{fe0f}", 8, "\u{231a}\u{fe0f}", "\u{231a}\u{fe0f}      "),
        ("\u{2713} \u{2717} \u{2605} \u{276f} \u{279c}", -1, "", ""),
        ("\u{2713} \u{2717} \u{2605} \u{276f} \u{279c}", 0, "", ""),
        ("\u{2713} \u{2717} \u{2605} \u{276f} \u{279c}", 1, "\u{2026}", "\u{2026}"),
        ("\u{2713} \u{2717} \u{2605} \u{276f} \u{279c}", 2, "\u{2713}\u{2026}", "\u{2713}\u{2026}"),
        ("\u{2713} \u{2717} \u{2605} \u{276f} \u{279c}", 3, "\u{2713} \u{2026}", "\u{2713} \u{2026}"),
        ("\u{2713} \u{2717} \u{2605} \u{276f} \u{279c}", 4, "\u{2713} \u{2717}\u{2026}", "\u{2713} \u{2717}\u{2026}"),
        ("\u{2713} \u{2717} \u{2605} \u{276f} \u{279c}", 5, "\u{2713} \u{2717} \u{2026}", "\u{2713} \u{2717} \u{2026}"),
        ("\u{2713} \u{2717} \u{2605} \u{276f} \u{279c}", 8, "\u{2713} \u{2717} \u{2605} \u{276f}\u{2026}", "\u{2713} \u{2717} \u{2605} \u{276f}\u{2026}"),
        ("\u{ff71}\u{ff72}\u{ff73}", -1, "", ""),
        ("\u{ff71}\u{ff72}\u{ff73}", 0, "", ""),
        ("\u{ff71}\u{ff72}\u{ff73}", 1, "\u{2026}", "\u{2026}"),
        ("\u{ff71}\u{ff72}\u{ff73}", 2, "\u{ff71}\u{2026}", "\u{ff71}\u{2026}"),
        ("\u{ff71}\u{ff72}\u{ff73}", 3, "\u{ff71}\u{ff72}\u{ff73}", "\u{ff71}\u{ff72}\u{ff73}"),
        ("\u{ff71}\u{ff72}\u{ff73}", 4, "\u{ff71}\u{ff72}\u{ff73}", "\u{ff71}\u{ff72}\u{ff73} "),
        ("\u{ff71}\u{ff72}\u{ff73}", 5, "\u{ff71}\u{ff72}\u{ff73}", "\u{ff71}\u{ff72}\u{ff73}  "),
        ("\u{ff71}\u{ff72}\u{ff73}", 8, "\u{ff71}\u{ff72}\u{ff73}", "\u{ff71}\u{ff72}\u{ff73}     "),
        ("\u{ff21}\u{ff22}\u{ff23}", -1, "", ""),
        ("\u{ff21}\u{ff22}\u{ff23}", 0, "", ""),
        ("\u{ff21}\u{ff22}\u{ff23}", 1, "\u{2026}", "\u{2026}"),
        ("\u{ff21}\u{ff22}\u{ff23}", 2, "\u{2026}", "\u{2026} "),
        ("\u{ff21}\u{ff22}\u{ff23}", 3, "\u{ff21}\u{2026}", "\u{ff21}\u{2026}"),
        ("\u{ff21}\u{ff22}\u{ff23}", 4, "\u{ff21}\u{2026}", "\u{ff21}\u{2026} "),
        ("\u{ff21}\u{ff22}\u{ff23}", 5, "\u{ff21}\u{ff22}\u{2026}", "\u{ff21}\u{ff22}\u{2026}"),
        ("\u{ff21}\u{ff22}\u{ff23}", 8, "\u{ff21}\u{ff22}\u{ff23}", "\u{ff21}\u{ff22}\u{ff23}  "),
        ("\u{d55c}\u{ad6d}\u{c5b4}", -1, "", ""),
        ("\u{d55c}\u{ad6d}\u{c5b4}", 0, "", ""),
        ("\u{d55c}\u{ad6d}\u{c5b4}", 1, "\u{2026}", "\u{2026}"),
        ("\u{d55c}\u{ad6d}\u{c5b4}", 2, "\u{2026}", "\u{2026} "),
        ("\u{d55c}\u{ad6d}\u{c5b4}", 3, "\u{d55c}\u{2026}", "\u{d55c}\u{2026}"),
        ("\u{d55c}\u{ad6d}\u{c5b4}", 4, "\u{d55c}\u{2026}", "\u{d55c}\u{2026} "),
        ("\u{d55c}\u{ad6d}\u{c5b4}", 5, "\u{d55c}\u{ad6d}\u{2026}", "\u{d55c}\u{ad6d}\u{2026}"),
        ("\u{d55c}\u{ad6d}\u{c5b4}", 8, "\u{d55c}\u{ad6d}\u{c5b4}", "\u{d55c}\u{ad6d}\u{c5b4}  "),
        ("\u{2026}", -1, "", ""),
        ("\u{2026}", 0, "", ""),
        ("\u{2026}", 1, "\u{2026}", "\u{2026}"),
        ("\u{2026}", 2, "\u{2026}", "\u{2026} "),
        ("\u{2026}", 3, "\u{2026}", "\u{2026}  "),
        ("\u{2026}", 4, "\u{2026}", "\u{2026}   "),
        ("\u{2026}", 5, "\u{2026}", "\u{2026}    "),
        ("\u{2026}", 8, "\u{2026}", "\u{2026}       "),
        ("a\u{9}b", -1, "", ""),
        ("a\u{9}b", 0, "", ""),
        ("a\u{9}b", 1, "\u{2026}", "\u{2026}"),
        ("a\u{9}b", 2, "a\u{2026}", "a\u{2026}"),
        ("a\u{9}b", 3, "a\u{9}b", "a\u{9}b"),
        ("a\u{9}b", 4, "a\u{9}b", "a\u{9}b "),
        ("a\u{9}b", 5, "a\u{9}b", "a\u{9}b  "),
        ("a\u{9}b", 8, "a\u{9}b", "a\u{9}b     "),
        ("x\u{1}y", -1, "", ""),
        ("x\u{1}y", 0, "", ""),
        ("x\u{1}y", 1, "\u{2026}", "\u{2026}"),
        ("x\u{1}y", 2, "x\u{2026}", "x\u{2026}"),
        ("x\u{1}y", 3, "x\u{1}y", "x\u{1}y"),
        ("x\u{1}y", 4, "x\u{1}y", "x\u{1}y "),
        ("x\u{1}y", 5, "x\u{1}y", "x\u{1}y  "),
        ("x\u{1}y", 8, "x\u{1}y", "x\u{1}y     "),
        ("mixed \u{65e5}\u{672c} text \u{1f44d} end", -1, "", ""),
        ("mixed \u{65e5}\u{672c} text \u{1f44d} end", 0, "", ""),
        ("mixed \u{65e5}\u{672c} text \u{1f44d} end", 1, "\u{2026}", "\u{2026}"),
        ("mixed \u{65e5}\u{672c} text \u{1f44d} end", 2, "m\u{2026}", "m\u{2026}"),
        ("mixed \u{65e5}\u{672c} text \u{1f44d} end", 3, "mi\u{2026}", "mi\u{2026}"),
        ("mixed \u{65e5}\u{672c} text \u{1f44d} end", 4, "mix\u{2026}", "mix\u{2026}"),
        ("mixed \u{65e5}\u{672c} text \u{1f44d} end", 5, "mixe\u{2026}", "mixe\u{2026}"),
        ("mixed \u{65e5}\u{672c} text \u{1f44d} end", 8, "mixed \u{2026}", "mixed \u{2026} "),
        ("\u{fe0f}", -1, "", ""),
        ("\u{fe0f}", 0, "", ""),
        ("\u{fe0f}", 1, "\u{fe0f}", "\u{fe0f} "),
        ("\u{fe0f}", 2, "\u{fe0f}", "\u{fe0f}  "),
        ("\u{fe0f}", 3, "\u{fe0f}", "\u{fe0f}   "),
        ("\u{fe0f}", 4, "\u{fe0f}", "\u{fe0f}    "),
        ("\u{fe0f}", 5, "\u{fe0f}", "\u{fe0f}     "),
        ("\u{fe0f}", 8, "\u{fe0f}", "\u{fe0f}        "),
        ("a\u{fe0f}", -1, "", ""),
        ("a\u{fe0f}", 0, "", ""),
        ("a\u{fe0f}", 1, "\u{2026}", "\u{2026}"),
        ("a\u{fe0f}", 2, "a\u{fe0f}", "a\u{fe0f}"),
        ("a\u{fe0f}", 3, "a\u{fe0f}", "a\u{fe0f} "),
        ("a\u{fe0f}", 4, "a\u{fe0f}", "a\u{fe0f}  "),
        ("a\u{fe0f}", 5, "a\u{fe0f}", "a\u{fe0f}   "),
        ("a\u{fe0f}", 8, "a\u{fe0f}", "a\u{fe0f}      "),
        ("\u{65e5}\u{fe0f}", -1, "", ""),
        ("\u{65e5}\u{fe0f}", 0, "", ""),
        ("\u{65e5}\u{fe0f}", 1, "\u{2026}", "\u{2026}"),
        ("\u{65e5}\u{fe0f}", 2, "\u{65e5}\u{fe0f}", "\u{65e5}\u{fe0f}"),
        ("\u{65e5}\u{fe0f}", 3, "\u{65e5}\u{fe0f}", "\u{65e5}\u{fe0f} "),
        ("\u{65e5}\u{fe0f}", 4, "\u{65e5}\u{fe0f}", "\u{65e5}\u{fe0f}  "),
        ("\u{65e5}\u{fe0f}", 5, "\u{65e5}\u{fe0f}", "\u{65e5}\u{fe0f}   "),
        ("\u{65e5}\u{fe0f}", 8, "\u{65e5}\u{fe0f}", "\u{65e5}\u{fe0f}      "),
        ("\u{301}start", -1, "", ""),
        ("\u{301}start", 0, "", ""),
        ("\u{301}start", 1, "\u{301}\u{2026}", "\u{301}\u{2026}"),
        ("\u{301}start", 2, "\u{301}s\u{2026}", "\u{301}s\u{2026}"),
        ("\u{301}start", 3, "\u{301}st\u{2026}", "\u{301}st\u{2026}"),
        ("\u{301}start", 4, "\u{301}sta\u{2026}", "\u{301}sta\u{2026}"),
        ("\u{301}start", 5, "\u{301}start", "\u{301}start"),
        ("\u{301}start", 8, "\u{301}start", "\u{301}start   "),
        ("\u{1f004}\u{1f0cf}\u{1f18e}\u{1f191}", -1, "", ""),
        ("\u{1f004}\u{1f0cf}\u{1f18e}\u{1f191}", 0, "", ""),
        ("\u{1f004}\u{1f0cf}\u{1f18e}\u{1f191}", 1, "\u{2026}", "\u{2026}"),
        ("\u{1f004}\u{1f0cf}\u{1f18e}\u{1f191}", 2, "\u{2026}", "\u{2026} "),
        ("\u{1f004}\u{1f0cf}\u{1f18e}\u{1f191}", 3, "\u{1f004}\u{2026}", "\u{1f004}\u{2026}"),
        ("\u{1f004}\u{1f0cf}\u{1f18e}\u{1f191}", 4, "\u{1f004}\u{2026}", "\u{1f004}\u{2026} "),
        ("\u{1f004}\u{1f0cf}\u{1f18e}\u{1f191}", 5, "\u{1f004}\u{1f0cf}\u{2026}", "\u{1f004}\u{1f0cf}\u{2026}"),
        ("\u{1f004}\u{1f0cf}\u{1f18e}\u{1f191}", 8, "\u{1f004}\u{1f0cf}\u{1f18e}\u{1f191}", "\u{1f004}\u{1f0cf}\u{1f18e}\u{1f191}"),
        ("\u{20000}\u{20001}", -1, "", ""),
        ("\u{20000}\u{20001}", 0, "", ""),
        ("\u{20000}\u{20001}", 1, "\u{2026}", "\u{2026}"),
        ("\u{20000}\u{20001}", 2, "\u{2026}", "\u{2026} "),
        ("\u{20000}\u{20001}", 3, "\u{20000}\u{2026}", "\u{20000}\u{2026}"),
        ("\u{20000}\u{20001}", 4, "\u{20000}\u{20001}", "\u{20000}\u{20001}"),
        ("\u{20000}\u{20001}", 5, "\u{20000}\u{20001}", "\u{20000}\u{20001} "),
        ("\u{20000}\u{20001}", 8, "\u{20000}\u{20001}", "\u{20000}\u{20001}    "),
        ("abc\u{65e5}", -1, "", ""),
        ("abc\u{65e5}", 0, "", ""),
        ("abc\u{65e5}", 1, "\u{2026}", "\u{2026}"),
        ("abc\u{65e5}", 2, "a\u{2026}", "a\u{2026}"),
        ("abc\u{65e5}", 3, "ab\u{2026}", "ab\u{2026}"),
        ("abc\u{65e5}", 4, "abc\u{2026}", "abc\u{2026}"),
        ("abc\u{65e5}", 5, "abc\u{65e5}", "abc\u{65e5}"),
        ("abc\u{65e5}", 8, "abc\u{65e5}", "abc\u{65e5}   "),
    ];

    #[rustfmt::skip]
    const SANITIZED: &[(&str, &str)] = &[
        ("plain", "plain"),
        ("tab\u{9}here", "tab    here"),
        ("\u{1b}[31mred\u{1b}[0m", "red"),
        ("\u{1b}[1;31", ""),
        ("\u{1b}[1;31\u{0}x", "x"),
        ("a\u{1b}[?25lb", "ab"),
        ("\u{1b}]0;title\u{7}after", "after"),
        ("\u{1b}]8;;http://x\u{1b}\\link\u{1b}]8;;\u{1b}\\", "link"),
        ("\u{1b}]unterminated", ""),
        ("\u{1b}(Bok", "ok"),
        ("\u{1b}( ", ""),
        ("\u{1b}(", ""),
        ("\u{1b}", ""),
        ("x\u{1b}", "x"),
        ("\u{1b}Mup", "up"),
        ("\u{1b}\u{1b}[0mz", "[0mz"),
        ("c1\u{85}\u{9b}31mz", "c131mz"),
        ("del\u{7f}x", "delx"),
        ("bidi\u{202e}evil\u{202c}", "bidievil"),
        ("\u{2066}iso\u{2069}", "iso"),
        ("\u{61c}mark\u{200e}\u{200f}", "mark"),
        ("bell\u{7}", "bell"),
        ("\u{1b}[", ""),
        ("\u{1b}]", ""),
        ("\u{1b}[200~paste\u{1b}[201~", "paste"),
        ("\u{1b}[\u{1b}[31mX", "X"),
        ("\u{1b} ", ""),
        ("\u{1b} !", ""),
        ("\u{1b} !\u{1b}", ""),
        ("\u{65e5}\u{672c}\u{1b}[1m\u{8a9e}", "\u{65e5}\u{672c}\u{8a9e}"),
        ("\u{d}\u{a}", ""),
        ("\u{1b}[1;2\u{e9}x", "\u{e9}x"),
        ("ok\u{80}", "ok"),
        ("\u{1b}]\u{1b}", ""),
        ("\u{1b}]\u{1b}\\", ""),
    ];

    #[rustfmt::skip]
    const SKIPS: &[(&str, i64, i64)] = &[
        ("\u{1b}[31mred\u{1b}[0m", 0, 4),
        ("\u{1b}[31mred\u{1b}[0m", 8, 11),
        ("\u{1b}[1;31", 0, 5),
        ("\u{1b}[1;31\u{0}x", 0, 5),
        ("a\u{1b}[?25lb", 1, 6),
        ("\u{1b}]0;title\u{7}after", 0, 9),
        ("\u{1b}]8;;http://x\u{1b}\\link\u{1b}]8;;\u{1b}\\", 0, 14),
        ("\u{1b}]8;;http://x\u{1b}\\link\u{1b}]8;;\u{1b}\\", 13, 14),
        ("\u{1b}]8;;http://x\u{1b}\\link\u{1b}]8;;\u{1b}\\", 19, 25),
        ("\u{1b}]8;;http://x\u{1b}\\link\u{1b}]8;;\u{1b}\\", 24, 25),
        ("\u{1b}]unterminated", 0, 13),
        ("\u{1b}(Bok", 0, 2),
        ("\u{1b}( ", 0, 2),
        ("\u{1b}(", 0, 1),
        ("\u{1b}", 0, 0),
        ("x\u{1b}", 1, 1),
        ("\u{1b}Mup", 0, 1),
        ("\u{1b}\u{1b}[0mz", 0, 1),
        ("\u{1b}\u{1b}[0mz", 1, 4),
        ("\u{1b}[", 0, 1),
        ("\u{1b}]", 0, 1),
        ("\u{1b}[200~paste\u{1b}[201~", 0, 5),
        ("\u{1b}[200~paste\u{1b}[201~", 11, 16),
        ("\u{1b}[\u{1b}[31mX", 0, 1),
        ("\u{1b}[\u{1b}[31mX", 2, 6),
        ("\u{1b} ", 0, 1),
        ("\u{1b} !", 0, 2),
        ("\u{1b} !\u{1b}", 0, 2),
        ("\u{1b} !\u{1b}", 3, 3),
        ("\u{65e5}\u{672c}\u{1b}[1m\u{8a9e}", 2, 5),
        ("\u{1b}[1;2\u{e9}x", 0, 4),
        ("\u{1b}]\u{1b}", 0, 2),
        ("\u{1b}]\u{1b}", 2, 2),
        ("\u{1b}]\u{1b}\\", 0, 3),
        ("\u{1b}]\u{1b}\\", 2, 3),
    ];

    type Split = (&'static [&'static [u8]], &'static [&'static [u8]], &'static [u8]);
    #[rustfmt::skip]
    const SPLITS: &[Split] = &[
        (&[b"abc"], &[b"a", b"b", b"c"], b""),
        (&[b"a\x1b[A"], &[b"a", b"\x1b[A"], b""),
        (&[b"\x1b"], &[b"\x1b"], b""),
        (&[b"\x1b[", b"A"], &[b"\x1b[A"], b""),
        (&[b"\x1b[1;5", b"A"], &[b"\x1b[1;5A"], b""),
        (&[b"\xc3", b"\xa9"], &[b"\xc3\xa9"], b""),
        (&[b"x\xe6", b"\x97", b"\xa5y"], &[b"x", b"\xe6\x97\xa5", b"y"], b""),
        (&[b"\xf0\x9f", b"\x91\x8d"], &[b"\xf0\x9f\x91\x8d"], b""),
        (&[b"123456789"], &[b"123456789"], b""),
        (&[b"12345678"], &[b"1", b"2", b"3", b"4", b"5", b"6", b"7", b"8"], b""),
        (&[b"\xe6\x97\xa5\xe6\x9c\xac\xe8\xaa\x9e\xe3\x83\x86\xe3\x82\xad\xe3\x82\xb9\xe3\x83\x88\xe3\x81\xa7\xe3\x81\x99"], &[b"\xe6\x97\xa5\xe6\x9c\xac\xe8\xaa\x9e\xe3\x83\x86\xe3\x82\xad\xe3\x82\xb9\xe3\x83\x88\xe3\x81\xa7\xe3\x81\x99"], b""),
        (&[b"\x1bOA\x1bOB"], &[b"\x1bOA", b"\x1bOB"], b""),
        (&[b"\x1bO"], &[b"\x1bO"], b""),
        (&[b"\x1b[<0;10;5M\x1b[<0;10;5m"], &[b"\x1b[<0;10;5M", b"\x1b[<0;10;5m"], b""),
        (&[b"\x1b[1;1;1;1;1;1;1;1;1;1;1;1;1;1;1;1;1;1;1;1;"], &[], b""),
        (&[b"\x1b[111111111111111111111111111111"], &[], b"\x1b[111111111111111111111111111111"),
        (&[b"\x1b[1111111111111111111111111111111"], &[], b""),
        (&[b"\xff\xfe"], &[b"\xff", b"\xfe"], b""),
        (&[b"\x80"], &[b"\x80"], b""),
        (&[b"ab\x1b[Bcd"], &[b"a", b"b", b"\x1b[B", b"c", b"d"], b""),
        (&[b"\x1b[200~hello\x1b[201~"], &[b"\x1b[200~", b"h", b"e", b"l", b"l", b"o", b"\x1b[201~"], b""),
        (&[b"\x1b\x7f\x1bb\x1bf"], &[b"\x1b\x7f", b"\x1bb", b"\x1bf"], b""),
        (&[b"\x1b\x1b"], &[b"\x1b\x1b"], b""),
        (&[b"a\xe2\x82"], &[b"a"], b"\xe2\x82"),
        (&[b"a\xe2("], &[b"a", b"\xe2", b"("], b""),
        (&[b"a\xed\xa0"], &[b"a", b"\xed", b"\xa0"], b""),
        (&[b"a\xf4\x90"], &[b"a", b"\xf4", b"\x90"], b""),
        (&[b"a\xc0"], &[b"a", b"\xc0"], b""),
        (&[b"a\x80\x80\x80\x80"], &[b"a", b"\x80", b"\x80", b"\x80", b"\x80"], b""),
        (&[b"\xf0\x9f\x91"], &[], b"\xf0\x9f\x91"),
        (&[b"this is a long paste\xe2\x82", b"\xac and more"], &[b"this is a long paste", b"\xe2\x82\xac and more"], b""),
        (&[b"\x0d\x0a\x09\x7f"], &[b"\x0d", b"\x0a", b"\x09", b"\x7f"], b""),
        (&[b"\x1b[27;2;13~\x1b[13;2u"], &[b"\x1b[27;2;13~", b"\x1b[13;2u"], b""),
        (&[b"q", b"\x1b", b"[B"], &[b"q", b"\x1b", b"[", b"B"], b""),
    ];

    type MouseCase = (&'static [u8], Option<(i64, i64, i64, bool)>);
    #[rustfmt::skip]
    const MOUSE: &[MouseCase] = &[
        (b"\x1b[<0;10;5M", Some((0, 10, 5, true))),
        (b"\x1b[<0;10;5m", Some((0, 10, 5, false))),
        (b"\x1b[<64;1;1M", Some((64, 1, 1, true))),
        (b"\x1b[<35;120;40M", Some((35, 120, 40, true))),
        (b"\x1b[<0;10M", None),
        (b"\x1b[<0;10;5;1M", None),
        (b"\x1b[<a;1;1M", None),
        (b"\x1b[<0;1;1x", None),
        (b"\x1b[0;1;1M", None),
        (b"\x1b[<;;M", None),
        (b"\x1b[<+1;-2;3M", Some((1, -2, 3, true))),
        (b"\x1b[<1;2;3", None),
        (b"\x1b[<M", None),
        (b"x[<0;1;1M", None),
        (b"\x1b[<0;1;99999999999999999999M", None),
        (b"\x1b[<0; 1;1M", None),
    ];

    #[rustfmt::skip]
    const UPDOWN: &[(&[u8], bool, bool)] = &[
        (b"k", true, false),
        (b"j", false, true),
        (b"K", false, false),
        (b"\x1b[A", true, false),
        (b"\x1b[B", false, true),
        (b"\x1b[1;2A", false, false),
        (b"\x1b[1;5B", false, false),
        (b"\x1bOA", false, false),
        (b"\x1b[", false, false),
        (b"kk", false, false),
        (b"\x0d", false, false),
        (b"\x0a", false, false),
        (b"\x1b", false, false),
        (b"\x1b[27;2;13~", false, false),
        (b"\x1b[13;2u", false, false),
        (b"\x1b[5~", false, false),
        (b"\x1b[6~", false, false),
        (b"\x1b[6;2~", false, false),
        (b"\x1b[5;5~", false, false),
        (b"\x1b[6", false, false),
        (b"", false, false),
    ];

    #[rustfmt::skip]
    const COLOR_BGS: &[(&str, &str)] = &[
        ("31", "41"),
        ("30", "40"),
        ("37", "47"),
        ("38", "38"),
        ("90", "100"),
        ("97", "107"),
        ("98", "98"),
        ("29", "29"),
        ("38;2;1;2;3", "48;2;1;2;3"),
        ("38;5;3", "48;5;3"),
        ("48;5;3", "48;5;3"),
        ("", ""),
        ("+31", "41"),
        ("-31", "-31"),
        ("abc", "abc"),
        ("1", "1"),
    ];

    #[rustfmt::skip]
    const STRIPPED: &[(&str, &str)] = &[
        ("plain", "plain"),
        ("\u{1b}[1;31mX\u{1b}[0m", "X"),
        ("\u{1b}[38;2;1;2;3mY", "Y"),
        ("\u{1b}[?25l", "\u{1b}[?25l"),
        ("\u{1b}[m", ""),
        ("\u{1b}[1;", "\u{1b}[1;"),
        ("\u{1b}[1;x", "\u{1b}[1;x"),
        ("a\u{1b}[0m\u{1b}[1mb\u{1b}[2;3;4mc", "abc"),
        ("\u{1b}\u{1b}[1mz", "\u{1b}z"),
        ("\u{65e5}\u{1b}[7m\u{672c}\u{1b}[0m", "\u{65e5}\u{672c}"),
        ("\u{1b}[1m\u{1b}[", "\u{1b}["),
        ("\u{1b}[12a3m", "\u{1b}[12a3m"),
    ];

    #[rustfmt::skip]
    const FRAMED: &[(&str, &str, &str)] = &[
        ("", "", ""),
        ("\u{256d}\u{2500}\u{256e}", "", "\u{256d}\u{2500}\u{256e}"),
        ("\u{256d}\u{2500} \u{1b}[1mT\u{1b}[0m \u{2500}\u{256e}", "", "\u{256d}\u{2500} \u{1b}[1mT\u{1b}[0m \u{2500}\u{256e}"),
        ("\u{2502} x \u{2502}", "", "\u{2502} x \u{2502}"),
        ("\u{2502}", "", "\u{2502}"),
        ("\u{2502}x", "", "\u{2502}x"),
        ("x\u{2502}", "", "x\u{2502}"),
        ("\u{251c}\u{2500}\u{2500}\u{2524}", "", "\u{251c}\u{2500}\u{2500}\u{2524}"),
        ("plain", "", "plain"),
        ("\u{2570}\u{2500}\u{256f}", "", "\u{2570}\u{2500}\u{256f}"),
        ("\u{2502}\u{2502}", "", "\u{2502}\u{2502}"),
        ("\u{2502} \u{1b}[0m \u{2502}", "", "\u{2502} \u{1b}[0m \u{2502}"),
        ("", "\u{1b}[34m", ""),
        ("\u{256d}\u{2500}\u{256e}", "\u{1b}[34m", "\u{1b}[34m\u{256d}\u{2500}\u{256e}\u{1b}[0m"),
        ("\u{256d}\u{2500} \u{1b}[1mT\u{1b}[0m \u{2500}\u{256e}", "\u{1b}[34m", "\u{1b}[34m\u{256d}\u{2500} \u{1b}[1mT\u{1b}[0m\u{1b}[34m \u{2500}\u{256e}\u{1b}[0m"),
        ("\u{2502} x \u{2502}", "\u{1b}[34m", "\u{1b}[34m\u{2502}\u{1b}[0m x \u{1b}[34m\u{2502}\u{1b}[0m"),
        ("\u{2502}", "\u{1b}[34m", "\u{2502}"),
        ("\u{2502}x", "\u{1b}[34m", "\u{2502}x"),
        ("x\u{2502}", "\u{1b}[34m", "x\u{2502}"),
        ("\u{251c}\u{2500}\u{2500}\u{2524}", "\u{1b}[34m", "\u{1b}[34m\u{251c}\u{2500}\u{2500}\u{2524}\u{1b}[0m"),
        ("plain", "\u{1b}[34m", "plain"),
        ("\u{2570}\u{2500}\u{256f}", "\u{1b}[34m", "\u{1b}[34m\u{2570}\u{2500}\u{256f}\u{1b}[0m"),
        ("\u{2502}\u{2502}", "\u{1b}[34m", "\u{1b}[34m\u{2502}\u{1b}[0m\u{1b}[34m\u{2502}\u{1b}[0m"),
        ("\u{2502} \u{1b}[0m \u{2502}", "\u{1b}[34m", "\u{1b}[34m\u{2502}\u{1b}[0m \u{1b}[0m \u{1b}[34m\u{2502}\u{1b}[0m"),
        ("", "\u{1b}[38;2;1;2;3m", ""),
        ("\u{256d}\u{2500}\u{256e}", "\u{1b}[38;2;1;2;3m", "\u{1b}[38;2;1;2;3m\u{256d}\u{2500}\u{256e}\u{1b}[0m"),
        ("\u{256d}\u{2500} \u{1b}[1mT\u{1b}[0m \u{2500}\u{256e}", "\u{1b}[38;2;1;2;3m", "\u{1b}[38;2;1;2;3m\u{256d}\u{2500} \u{1b}[1mT\u{1b}[0m\u{1b}[38;2;1;2;3m \u{2500}\u{256e}\u{1b}[0m"),
        ("\u{2502} x \u{2502}", "\u{1b}[38;2;1;2;3m", "\u{1b}[38;2;1;2;3m\u{2502}\u{1b}[0m x \u{1b}[38;2;1;2;3m\u{2502}\u{1b}[0m"),
        ("\u{2502}", "\u{1b}[38;2;1;2;3m", "\u{2502}"),
        ("\u{2502}x", "\u{1b}[38;2;1;2;3m", "\u{2502}x"),
        ("x\u{2502}", "\u{1b}[38;2;1;2;3m", "x\u{2502}"),
        ("\u{251c}\u{2500}\u{2500}\u{2524}", "\u{1b}[38;2;1;2;3m", "\u{1b}[38;2;1;2;3m\u{251c}\u{2500}\u{2500}\u{2524}\u{1b}[0m"),
        ("plain", "\u{1b}[38;2;1;2;3m", "plain"),
        ("\u{2570}\u{2500}\u{256f}", "\u{1b}[38;2;1;2;3m", "\u{1b}[38;2;1;2;3m\u{2570}\u{2500}\u{256f}\u{1b}[0m"),
        ("\u{2502}\u{2502}", "\u{1b}[38;2;1;2;3m", "\u{1b}[38;2;1;2;3m\u{2502}\u{1b}[0m\u{1b}[38;2;1;2;3m\u{2502}\u{1b}[0m"),
        ("\u{2502} \u{1b}[0m \u{2502}", "\u{1b}[38;2;1;2;3m", "\u{1b}[38;2;1;2;3m\u{2502}\u{1b}[0m \u{1b}[0m \u{1b}[38;2;1;2;3m\u{2502}\u{1b}[0m"),
    ];

    #[rustfmt::skip]
    const ON_ROWS: &[(&str, &str, i64, &str)] = &[
        ("", "", -1, "\u{1b}[0m"),
        ("", "", 0, "\u{1b}[0m"),
        ("", "", 3, "   \u{1b}[0m"),
        ("", "", 8, "        \u{1b}[0m"),
        ("abc", "", -1, "abc\u{1b}[0m"),
        ("abc", "", 0, "abc\u{1b}[0m"),
        ("abc", "", 3, "abc\u{1b}[0m"),
        ("abc", "", 8, "abc     \u{1b}[0m"),
        ("a\u{1b}[0mb", "", -1, "a\u{1b}[0mb\u{1b}[0m"),
        ("a\u{1b}[0mb", "", 0, "a\u{1b}[0mb\u{1b}[0m"),
        ("a\u{1b}[0mb", "", 3, "a\u{1b}[0mb \u{1b}[0m"),
        ("a\u{1b}[0mb", "", 8, "a\u{1b}[0mb      \u{1b}[0m"),
        ("\u{1b}[1m\u{65e5}\u{672c}\u{1b}[0m", "", -1, "\u{1b}[1m\u{65e5}\u{672c}\u{1b}[0m\u{1b}[0m"),
        ("\u{1b}[1m\u{65e5}\u{672c}\u{1b}[0m", "", 0, "\u{1b}[1m\u{65e5}\u{672c}\u{1b}[0m\u{1b}[0m"),
        ("\u{1b}[1m\u{65e5}\u{672c}\u{1b}[0m", "", 3, "\u{1b}[1m\u{65e5}\u{672c}\u{1b}[0m\u{1b}[0m"),
        ("\u{1b}[1m\u{65e5}\u{672c}\u{1b}[0m", "", 8, "\u{1b}[1m\u{65e5}\u{672c}\u{1b}[0m    \u{1b}[0m"),
        ("toolongrow", "", -1, "toolongrow\u{1b}[0m"),
        ("toolongrow", "", 0, "toolongrow\u{1b}[0m"),
        ("toolongrow", "", 3, "toolongrow\u{1b}[0m"),
        ("toolongrow", "", 8, "toolongrow\u{1b}[0m"),
        ("", "\u{1b}[48;5;1m", -1, "\u{1b}[48;5;1m\u{1b}[0m"),
        ("", "\u{1b}[48;5;1m", 0, "\u{1b}[48;5;1m\u{1b}[0m"),
        ("", "\u{1b}[48;5;1m", 3, "\u{1b}[48;5;1m   \u{1b}[0m"),
        ("", "\u{1b}[48;5;1m", 8, "\u{1b}[48;5;1m        \u{1b}[0m"),
        ("abc", "\u{1b}[48;5;1m", -1, "\u{1b}[48;5;1mabc\u{1b}[0m"),
        ("abc", "\u{1b}[48;5;1m", 0, "\u{1b}[48;5;1mabc\u{1b}[0m"),
        ("abc", "\u{1b}[48;5;1m", 3, "\u{1b}[48;5;1mabc\u{1b}[0m"),
        ("abc", "\u{1b}[48;5;1m", 8, "\u{1b}[48;5;1mabc     \u{1b}[0m"),
        ("a\u{1b}[0mb", "\u{1b}[48;5;1m", -1, "\u{1b}[48;5;1ma\u{1b}[0m\u{1b}[48;5;1mb\u{1b}[0m"),
        ("a\u{1b}[0mb", "\u{1b}[48;5;1m", 0, "\u{1b}[48;5;1ma\u{1b}[0m\u{1b}[48;5;1mb\u{1b}[0m"),
        ("a\u{1b}[0mb", "\u{1b}[48;5;1m", 3, "\u{1b}[48;5;1ma\u{1b}[0m\u{1b}[48;5;1mb \u{1b}[0m"),
        ("a\u{1b}[0mb", "\u{1b}[48;5;1m", 8, "\u{1b}[48;5;1ma\u{1b}[0m\u{1b}[48;5;1mb      \u{1b}[0m"),
        ("\u{1b}[1m\u{65e5}\u{672c}\u{1b}[0m", "\u{1b}[48;5;1m", -1, "\u{1b}[48;5;1m\u{1b}[1m\u{65e5}\u{672c}\u{1b}[0m\u{1b}[48;5;1m\u{1b}[0m"),
        ("\u{1b}[1m\u{65e5}\u{672c}\u{1b}[0m", "\u{1b}[48;5;1m", 0, "\u{1b}[48;5;1m\u{1b}[1m\u{65e5}\u{672c}\u{1b}[0m\u{1b}[48;5;1m\u{1b}[0m"),
        ("\u{1b}[1m\u{65e5}\u{672c}\u{1b}[0m", "\u{1b}[48;5;1m", 3, "\u{1b}[48;5;1m\u{1b}[1m\u{65e5}\u{672c}\u{1b}[0m\u{1b}[48;5;1m\u{1b}[0m"),
        ("\u{1b}[1m\u{65e5}\u{672c}\u{1b}[0m", "\u{1b}[48;5;1m", 8, "\u{1b}[48;5;1m\u{1b}[1m\u{65e5}\u{672c}\u{1b}[0m\u{1b}[48;5;1m    \u{1b}[0m"),
        ("toolongrow", "\u{1b}[48;5;1m", -1, "\u{1b}[48;5;1mtoolongrow\u{1b}[0m"),
        ("toolongrow", "\u{1b}[48;5;1m", 0, "\u{1b}[48;5;1mtoolongrow\u{1b}[0m"),
        ("toolongrow", "\u{1b}[48;5;1m", 3, "\u{1b}[48;5;1mtoolongrow\u{1b}[0m"),
        ("toolongrow", "\u{1b}[48;5;1m", 8, "\u{1b}[48;5;1mtoolongrow\u{1b}[0m"),
    ];

    #[rustfmt::skip]
    const TOGGLES: &[(&str, &str, bool, bool, &str)] = &[
        ("-", "32", false, false, "\u{1b}[100m\u{1b}[37m \u{25cf}   \u{1b}[0m"),
        ("-", "32", false, true, "\u{1b}[100m\u{1b}[37m \u{25cf}   \u{1b}[0m"),
        ("-", "32", true, false, "\u{1b}[42m\u{1b}[30m\u{1b}[1m   \u{25cf} \u{1b}[0m"),
        ("-", "32", true, true, "\u{1b}[100m\u{1b}[37m\u{1b}[1m   \u{25cf} \u{1b}[0m"),
        ("catppuccin", "38;2;166;227;161", false, false, "\u{1b}[48;2;69;71;90m\u{1b}[38;2;127;132;156m \u{25cf}   \u{1b}[0m"),
        ("catppuccin", "38;2;166;227;161", false, true, "\u{1b}[48;2;69;71;90m\u{1b}[38;2;127;132;156m \u{25cf}   \u{1b}[0m"),
        ("catppuccin", "38;2;166;227;161", true, false, "\u{1b}[48;2;166;227;161m\u{1b}[38;2;24;24;37m\u{1b}[1m   \u{25cf} \u{1b}[0m"),
        ("catppuccin", "38;2;166;227;161", true, true, "\u{1b}[48;2;69;71;90m\u{1b}[38;2;127;132;156m\u{1b}[1m   \u{25cf} \u{1b}[0m"),
        ("tokyo-night", "38;2;158;206;106", false, false, "\u{1b}[48;2;65;72;104m\u{1b}[38;2;105;113;150m \u{25cf}   \u{1b}[0m"),
        ("tokyo-night", "38;2;158;206;106", false, true, "\u{1b}[48;2;65;72;104m\u{1b}[38;2;105;113;150m \u{25cf}   \u{1b}[0m"),
        ("tokyo-night", "38;2;158;206;106", true, false, "\u{1b}[48;2;158;206;106m\u{1b}[38;2;26;27;38m\u{1b}[1m   \u{25cf} \u{1b}[0m"),
        ("tokyo-night", "38;2;158;206;106", true, true, "\u{1b}[48;2;65;72;104m\u{1b}[38;2;105;113;150m\u{1b}[1m   \u{25cf} \u{1b}[0m"),
    ];

    #[rustfmt::skip]
    const PAINTS: &[(bool, &[&str], &str)] = &[
        (true, &["a", "b", "c"], "\u{1b}[?2026h\u{1b}[H\u{1b}[2J\u{1b}[1;1H\u{1b}[2Ka\u{1b}[2;1H\u{1b}[2Kb\u{1b}[3;1H\u{1b}[2Kc\u{1b}[?2026l"),
        (false, &["a", "X", "c"], "\u{1b}[?2026h\u{1b}[2;1H\u{1b}[2KX\u{1b}[?2026l"),
        (false, &["a", "X", "c"], ""),
        (false, &["a", "X"], "\u{1b}[?2026h\u{1b}[3;1H\u{1b}[2K\u{1b}[?2026l"),
        (false, &["a", "X", "c", "d"], "\u{1b}[?2026h\u{1b}[3;1H\u{1b}[2Kc\u{1b}[4;1H\u{1b}[2Kd\u{1b}[?2026l"),
        (false, &[], "\u{1b}[?2026h\u{1b}[1;1H\u{1b}[2K\u{1b}[2;1H\u{1b}[2K\u{1b}[3;1H\u{1b}[2K\u{1b}[4;1H\u{1b}[2K\u{1b}[?2026l"),
        (false, &["\u{65e5}\u{672c}", ""], "\u{1b}[?2026h\u{1b}[1;1H\u{1b}[2K\u{65e5}\u{672c}\u{1b}[2;1H\u{1b}[2K\u{1b}[?2026l"),
        (true, &["z"], "\u{1b}[?2026h\u{1b}[H\u{1b}[2J\u{1b}[1;1H\u{1b}[2Kz\u{1b}[?2026l"),
        (true, &[], "\u{1b}[?2026h\u{1b}[H\u{1b}[2J\u{1b}[?2026l"),
    ];

    #[rustfmt::skip]
    const DECODES: &[(&[u8], char, usize, bool, i64)] = &[
        (b"", '\u{fffd}', 0, false, 0),
        (b"a", '\u{61}', 1, true, 1),
        (b"\xc3\xa9", '\u{e9}', 2, true, 1),
        (b"\xe6\x97\xa5", '\u{65e5}', 3, true, 1),
        (b"\xf0\x9f\x91\x8d", '\u{1f44d}', 4, true, 1),
        (b"\xff", '\u{fffd}', 1, true, 1),
        (b"\xc3", '\u{fffd}', 1, false, 1),
        (b"\xe2\x82", '\u{fffd}', 1, false, 2),
        (b"\xe2\x82\xac", '\u{20ac}', 3, true, 1),
        (b"\xed\xa0\x80", '\u{fffd}', 1, true, 3),
        (b"\xc0\x80", '\u{fffd}', 1, true, 2),
        (b"\xf4\x90\x80\x80", '\u{fffd}', 1, true, 4),
        (b"\xf0\x9f\x91", '\u{fffd}', 1, false, 3),
        (b"\x80abc", '\u{fffd}', 1, true, 4),
        (b"\xef\xbf\xbd", '\u{fffd}', 3, true, 1),
        (b"ab", '\u{61}', 1, true, 2),
    ];

    #[rustfmt::skip]
    const FULL_RUNES: (u64, u64) = (64525, 2074525247);
}
