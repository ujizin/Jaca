//! Port of cloudhome_login.go: the home's Open Terminal.

use std::ffi::{OsStr, OsString};
use std::process::{Command, Stdio};

use serde::Deserialize;

use crate::*;

/// open_login_terminal is the home's Open Terminal. Inside Herdr it opens a new tab and runs the
/// sign-in command there, so the login starts without leaving Herdr. Elsewhere it does what the
/// app does: it opens Terminal, where the user runs the command.
pub fn open_login_terminal() -> Res<()> {
    if !under_herdr() {
        return run_quiet("open", &["-a", "Terminal"]);
    }
    // Go's os.Getenv keeps the raw bytes, so a value that is not UTF-8 reaches herdr unchanged.
    let herdr = env_or_os("HERDR_BIN_PATH", "herdr");
    let mut args: Vec<OsString> =
        ["tab", "create", "--focus", "--label", CLOUD_AUTH_COMMAND].iter().map(OsString::from).collect();
    // A plugin pane gets the context JSON; a popup opened by a custom keybinding gets the id alone.
    let mut ws = env_or_os("HERDR_ACTIVE_WORKSPACE_ID", &read_herdr_context().workspace_id);
    if ws.is_empty() {
        ws = std::env::var_os("HERDR_WORKSPACE_ID").unwrap_or_default();
    }
    if !ws.is_empty() {
        args.push("--workspace".into());
        args.push(ws);
    }
    let (out, err) = combined_output(&herdr, &args);
    let pane_id = new_tab_pane(&out, err)?;
    let (out, err) =
        combined_output(&herdr, &["pane".into(), "run".into(), pane_id.into(), CLOUD_AUTH_COMMAND.into()]);
    herdr_error(&out, err)
}

/// run_quiet runs a command with the standard streams on /dev/null, as Go's exec.Command(...).Run()
/// does, so nothing it prints lands on the TUI. The error is Go's: why it didn't start, or the
/// exit status text.
pub fn run_quiet(name: &str, args: &[&str]) -> Res<()> {
    let path = go_exec_path(OsStr::new(name))?;
    let status = Command::new(&path)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| go_start_error(&path, &e))?;
    if !status.success() {
        return Err(exit_status_text(&status).into());
    }
    Ok(())
}

/// combined_output runs a command and returns what it printed and why it failed, as Go's
/// CombinedOutput does: stdout and stderr share one pipe, so the output keeps the order the
/// command wrote it in.
pub(crate) fn combined_output(name: impl AsRef<OsStr>, args: &[OsString]) -> (Vec<u8>, Option<AnyError>) {
    let path = match go_exec_path(name.as_ref()) {
        Ok(path) => path,
        Err(e) => return (Vec::new(), Some(e)),
    };
    match crate::rpc::combined_output(Command::new(&path).args(args)) {
        Ok((status, out)) => {
            let err: Option<AnyError> =
                if status.success() { None } else { Some(exit_status_text(&status).into()) };
            (out, err)
        }
        Err(e) => (Vec::new(), Some(go_start_error(&path, &e).into())),
    }
}

/// go_exec_path is the path exec.Command runs: a name with a slash as it is, else the result of
/// exec.LookPath, whose error text Go returns before anything starts.
fn go_exec_path(name: &OsStr) -> Res<std::path::PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    if name.as_bytes().contains(&b'/') {
        return Ok(std::path::PathBuf::from(name));
    }
    Ok(go_look_path(&name.to_string_lossy())?)
}

/// go_start_error is the text of Go's error when exec can't start path:
/// "fork/exec <path>: no such file or directory".
fn go_start_error(path: &std::path::Path, e: &std::io::Error) -> String {
    format!("fork/exec {}: {}", path.display(), crate::rpc::go_errno_text(e))
}

/// new_tab_pane reads the id of a new tab's pane from what `herdr tab create` printed
/// (.result.root_pane.pane_id), or why the tab didn't open.
pub fn new_tab_pane(out: &[u8], run_err: Option<AnyError>) -> Res<String> {
    herdr_error(out, run_err)?;
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct RootPane {
        #[serde(rename = "pane_id")]
        pane_id: String,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct ResultPart {
        #[serde(rename = "root_pane")]
        root_pane: RootPane,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Reply {
        #[serde(rename = "result")]
        result: ResultPart,
    }
    let reply = unmarshal_bytes::<Reply>(out).unwrap_or_default();
    if reply.result.root_pane.pane_id.is_empty() {
        // The tab is open but can't be addressed, so the command can't be run in it.
        return Err("herdr tab create: no pane_id".into());
    }
    Ok(reply.result.root_pane.pane_id)
}

/// herdr_error is why a herdr command failed: the message of its error reply, else the first
/// line it printed, else the error of running it. Ok when it succeeded.
pub fn herdr_error(out: &[u8], run_err: Option<AnyError>) -> Res<()> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct ErrorPart {
        #[serde(rename = "message")]
        message: String,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Reply {
        #[serde(rename = "error")]
        error: Option<ErrorPart>,
    }
    let reply = unmarshal_bytes::<Reply>(out).unwrap_or_default();
    if let Some(e) = &reply.error
        && !e.message.is_empty()
    {
        return Err(e.message.clone().into());
    }
    if let Some(run_err) = run_err {
        let text = first_line(out);
        if !text.is_empty() {
            return Err(text.into());
        }
        return Err(run_err);
    }
    Ok(())
}

pub fn first_line(out: &[u8]) -> String {
    // Go keeps the raw bytes; each invalid byte shows as one U+FFFD, as Go's rune loop reads it.
    let text = go_utf8_lossy(out);
    let trimmed = text.trim();
    trimmed.split('\n').next().unwrap_or("").trim().to_string()
}
