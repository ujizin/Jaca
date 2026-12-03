//! Port of projectsherdr.go.
//!
//! What the Projects pane does outside jacad: the launch of a Claude Code session in Herdr
//! (the app's HerdrService), the app's settings it shares, Zed, Finder and the folder chooser.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::*;

// The app's defaults domain and the two keys the pane shares with it (ProjectsModel).
pub const JACA_DEFAULTS_DOMAIN: &str = "dev.srsouza.Jaca";
pub const VIEW_MODE_KEY: &str = "jaca.projectsViewMode";
pub const HERDR_COMMAND_KEY: &str = "jaca.herdr.claudeCommand";
pub const DEFAULT_HERDR_COMMAND: &str = "claude --permission-mode bypassPermissions";

/// READ_DEFAULT reads one of the app's settings: (value, set, read). set is false when the key
/// has no value; read is false when `defaults` could not be asked in time, which says nothing
/// about the value. Replaced in tests.
#[allow(clippy::type_complexity)]
pub static READ_DEFAULT: Seam<dyn Fn(&str) -> (String, bool, bool) + Send + Sync> =
    Seam::new(|| Arc::new(read_default_default));

/// read_default calls READ_DEFAULT.
pub fn read_default(key: &str) -> (String, bool, bool) {
    (READ_DEFAULT.get())(key)
}

fn read_default_default(key: &str) -> (String, bool, bool) {
    let args = ["read", JACA_DEFAULTS_DOMAIN, key];
    match prj_output_within("defaults", &args, Duration::from_millis(300), Duration::from_millis(100)) {
        Some((out, status)) if status.success() => {
            (String::from_utf8_lossy(&out).trim_end_matches('\n').to_string(), true, true)
        }
        // `defaults read` exits 1 for a key or a domain that is not there
        Some((_, status)) if status.code() == Some(1) => (String::new(), false, true),
        _ => (String::new(), false, false),
    }
}

/// WRITE_DEFAULT stores one of the app's settings, as a string. Replaced in tests.
#[allow(clippy::type_complexity)]
pub static WRITE_DEFAULT: Seam<dyn Fn(&str, &str) -> Res<()> + Send + Sync> =
    Seam::new(|| Arc::new(write_default_default));

/// write_default calls WRITE_DEFAULT.
pub fn write_default(key: &str, value: &str) -> Res<()> {
    (WRITE_DEFAULT.get())(key, value)
}

fn write_default_default(key: &str, value: &str) -> Res<()> {
    let (out, err) = prj_combined_output("defaults", &["write", JACA_DEFAULTS_DOMAIN, key, "-string", value]);
    if let Some(err) = err {
        let text = first_line(&out);
        if !text.is_empty() {
            return Err(text.into());
        }
        return Err(err);
    }
    Ok(())
}

/// HerdrResult is what a herdr command printed and its exit code.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HerdrResult {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i64,
}

/// HerdrRunFn is the herdr CLI as HERDR_RUN runs it: the arguments, then what the command
/// printed. The tests' HerdrFake answers with one of these.
pub type HerdrRunFn = dyn Fn(&[&str]) -> Res<HerdrResult> + Send + Sync;

/// HERDR_RUN runs the herdr CLI. The error is for a command that could not be started; one
/// that ran and failed comes back with its exit code. Replaced in tests.
pub static HERDR_RUN: Seam<HerdrRunFn> = Seam::new(|| Arc::new(herdr_run_default));

/// herdr_run calls HERDR_RUN.
pub fn herdr_run(args: &[&str]) -> Res<HerdrResult> {
    (HERDR_RUN.get())(args)
}

/// go_command_path is the program exec.Command runs for name: a name with no slash is looked up
/// in $PATH first (exec.LookPath). A name that is not found fails with an io::Error of kind
/// NotFound (herdr_start_error's "herdr CLI not found"); one found only through a relative $PATH
/// entry fails with any other kind (Go's exec.ErrDot).
pub fn go_command_path(name: &str) -> std::io::Result<std::path::PathBuf> {
    if name.is_empty() || name.contains('/') {
        return Ok(name.into());
    }
    go_look_path(name).map_err(|text| {
        let kind = if text.ends_with("executable file not found in $PATH") {
            std::io::ErrorKind::NotFound
        } else {
            std::io::ErrorKind::Other
        };
        std::io::Error::new(kind, text)
    })
}

/// go_command_path_os is go_command_path for a name with the raw bytes os.Getenv returns: a
/// name with a slash runs as it is, byte for byte.
fn go_command_path_os(name: &std::ffi::OsStr) -> std::io::Result<std::path::PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    if name.as_bytes().contains(&b'/') {
        return Ok(name.into());
    }
    go_command_path(&name.to_string_lossy())
}

fn herdr_run_default(args: &[&str]) -> Res<HerdrResult> {
    let bin = go_command_path_os(&env_or_os("HERDR_BIN_PATH", "herdr"))?;
    let out = std::process::Command::new(bin).args(args).output()?;
    // Go keeps the raw bytes; its []rune reads one U+FFFD per invalid byte, as go_utf8_lossy does.
    let mut res = HerdrResult {
        stdout: go_utf8_lossy(&out.stdout).into_owned(),
        stderr: go_utf8_lossy(&out.stderr).into_owned(),
        exit_code: 0,
    };
    if !out.status.success() {
        // Go's ExitCode is -1 for a command a signal ended.
        res.exit_code = out.status.code().map_or(-1, i64::from);
    }
    Ok(res)
}

/// HERDR_PANE_WAIT is the pause between two looks for a new tab's pane, and HERDR_PANE_TRIES how
/// many looks there are (HerdrService.resolvePane). Go's `herdrPaneWait`, a variable the tests
/// replace: read it with herdr_pane_wait, replace it with put_herdr_pane_wait.
pub static HERDR_PANE_WAIT: Mutex<Duration> = Mutex::new(Duration::from_millis(200));

/// herdr_pane_wait is HERDR_PANE_WAIT's value.
pub fn herdr_pane_wait() -> Duration {
    *lock(&HERDR_PANE_WAIT)
}

/// put_herdr_pane_wait replaces HERDR_PANE_WAIT and returns the value it had, for a test to put
/// back.
pub fn put_herdr_pane_wait(d: Duration) -> Duration {
    std::mem::replace(&mut *lock(&HERDR_PANE_WAIT), d)
}

pub const HERDR_PANE_TRIES: i64 = 30;

/// HerdrTarget is what to launch and where (HerdrService.LaunchTarget).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HerdrTarget {
    /// keys the Space
    pub project_root: String,
    pub project_name: String,
    /// where claude runs: the project root or a worktree
    pub folder: String,
    /// a linked worktree: claude runs in it as it is
    pub is_worktree: bool,
    /// the root is a git repo: claude starts a new worktree
    pub has_git: bool,
    /// what the user typed: the tab's label and the new worktree's name
    pub tab_name: String,
}

/// herdr_failure is why a herdr command failed (HerdrService.message): what it wrote to stderr,
/// else to stdout, else its exit code.
pub fn herdr_failure(res: &HerdrResult) -> AnyError {
    let text = res.stderr.trim();
    if !text.is_empty() {
        return text.into();
    }
    let text = res.stdout.trim();
    if !text.is_empty() {
        return text.into();
    }
    format!("herdr exited with code {}", res.exit_code).into()
}

/// herdr_start_error is the reason for a herdr command that could not be started: the app's
/// text for a missing CLI, else the one its toast falls back to. A missing CLI is an
/// std::io::Error of kind NotFound (Go's exec.ErrNotFound or os.ErrNotExist).
pub fn herdr_start_error(err: &AnyError) -> AnyError {
    if err.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        return "herdr CLI not found".into();
    }
    "launch failed".into()
}

/// herdr_bad_response is the app's error for a reply that can't be read, with its first 200
/// characters.
pub fn herdr_bad_response(stdout: &str) -> AnyError {
    let cut: String = stdout.chars().take(200).collect();
    format!("Unexpected herdr response: {cut}").into()
}

/// The reply of a herdr command: its result, decoded into T. A missing or null result leaves T
/// at its zero value (Go decodes into the `out` it was given).
#[derive(Default, Deserialize)]
#[serde(default, bound(deserialize = "T: DeserializeOwned + Default"))]
struct HerdrEnvelope<T> {
    #[serde(rename = "result", deserialize_with = "herdr_result")]
    result: T,
}

/// herdr_result reads every occurrence of the reply's "result" key the way Go decodes them into
/// `struct{ Result any }` with Result set to the caller's pointer: each object until the first
/// null decodes into the same T (objects merge); the null only clears the interface, so T keeps
/// what it got, and any later value goes into a new `any` that nobody reads.
fn herdr_result<'de, D: serde::Deserializer<'de>, T: DeserializeOwned + Default>(
    d: D,
) -> Result<T, D::Error> {
    let raws = KeyOccurrences::deserialize(d)?.0;
    let attached: Vec<&str> = raws.iter().map(|raw| raw.get()).take_while(|text| *text != "null").collect();
    if attached.is_empty() {
        return Ok(T::default());
    }
    // json.Unmarshal decodes a repeated field into the same value in turn, as unmarshal does.
    #[derive(Default, Deserialize)]
    #[serde(default, bound(deserialize = "T: DeserializeOwned + Default"))]
    struct Merged<T> {
        #[serde(rename = "r")]
        r: T,
    }
    let text = format!("{{{}}}", attached.iter().map(|t| format!("\"r\":{t}")).collect::<Vec<_>>().join(","));
    unmarshal::<Merged<T>>(&text).map(|m| m.r).map_err(serde::de::Error::custom)
}

/// herdr_call runs a command that has to succeed and decodes its reply's result into a T.
pub fn herdr_call<T: DeserializeOwned + Default>(args: &[&str]) -> Res<(HerdrResult, T)> {
    let res = herdr_run(args).map_err(|err| herdr_start_error(&err))?;
    if res.exit_code != 0 {
        return Err(herdr_failure(&res));
    }
    match unmarshal::<HerdrEnvelope<T>>(&res.stdout) {
        Ok(envelope) => Ok((res, envelope.result)),
        Err(_) => Err(herdr_bad_response(&res.stdout)),
    }
}

/// `workspace list`'s result. A reply without the list (workspaces None) is not "no Space yet".
#[derive(Default, Deserialize)]
#[serde(default)]
struct HerdrWorkspaceList {
    #[serde(rename = "workspaces")]
    workspaces: Option<Vec<HerdrWorkspace>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct HerdrWorkspace {
    #[serde(rename = "workspace_id")]
    id: String,
    #[serde(rename = "label")]
    label: Option<String>,
    #[serde(rename = "worktree")]
    worktree: Option<HerdrWorkspaceWorktree>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct HerdrWorkspaceWorktree {
    #[serde(rename = "checkout_path")]
    checkout_path: String,
    #[serde(rename = "repo_root")]
    repo_root: String,
}

/// `workspace create`'s result.
#[derive(Default, Deserialize)]
#[serde(default)]
struct HerdrCreated {
    #[serde(rename = "workspace")]
    workspace: HerdrCreatedWorkspace,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct HerdrCreatedWorkspace {
    #[serde(rename = "workspace_id")]
    id: String,
}

/// `tab create`'s result.
#[derive(Default, Deserialize)]
#[serde(default)]
struct HerdrTab {
    #[serde(rename = "tab")]
    tab: HerdrTabId,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct HerdrTabId {
    #[serde(rename = "tab_id")]
    id: String,
}

/// `pane list`'s whole reply (read with herdr_run, not herdr_call: a failed look is retried).
#[derive(Default, Deserialize)]
#[serde(default)]
struct HerdrPanes {
    #[serde(rename = "result")]
    result: HerdrPanesResult,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct HerdrPanesResult {
    #[serde(rename = "panes")]
    panes: Vec<HerdrPane>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct HerdrPane {
    #[serde(rename = "pane_id")]
    pane_id: String,
    #[serde(rename = "tab_id")]
    tab_id: String,
}

/// herdr_launch is HerdrService.launch: it finds or creates the project's Space, opens a tab
/// in the target folder, finds the tab's pane and runs the launch line there. progress gets
/// each step's text, in order. It returns the labels of the Space and the tab.
///
/// It runs off the loop: progress is called on the thread that runs it.
pub fn herdr_launch(
    t: &HerdrTarget,
    claude_command: &str,
    progress: &mut dyn FnMut(&str),
) -> Res<(String, String)> {
    let mut tab_label = t.tab_name.clone();
    if tab_label.is_empty() {
        tab_label = prj_path_base(&t.folder);
    }

    progress(&format!("Finding Herdr Space for {}…", t.project_name));
    let (res, list) = herdr_call::<HerdrWorkspaceList>(&["workspace", "list"])?;
    let Some(workspaces) = list.workspaces else {
        // A reply without the list is not "no Space yet": creating one on it would duplicate
        // the project's Space. The app fails the same way.
        return Err(herdr_bad_response(&res.stdout));
    };
    let root_path = prj_path_clean(&t.project_root);
    let mut workspace_id = String::new();
    let mut workspace_label = String::new();
    for ws in &workspaces {
        let in_repo =
            ws.worktree.as_ref().is_some_and(|w| w.repo_root == root_path || w.checkout_path == root_path);
        if ws.id.is_empty() || !(in_repo || ws.label.as_deref() == Some(t.project_name.as_str())) {
            continue;
        }
        workspace_id = ws.id.clone();
        workspace_label = t.project_name.clone();
        if let Some(label) = &ws.label {
            workspace_label = label.clone();
        }
        let _ = herdr_run(&["workspace", "focus", &workspace_id]); // the launch goes on without the focus
        break;
    }
    if workspace_id.is_empty() {
        progress(&format!("Creating Herdr Space '{}'…", t.project_name));
        let (res, created) = herdr_call::<HerdrCreated>(&[
            "workspace",
            "create",
            "--cwd",
            &root_path,
            "--label",
            &t.project_name,
            "--focus",
        ])?;
        if created.workspace.id.is_empty() {
            return Err(herdr_bad_response(&res.stdout));
        }
        workspace_id = created.workspace.id;
        workspace_label = t.project_name.clone();
    }

    progress(&format!("Creating tab '{tab_label}' in Herdr…"));
    let (res, tab) = herdr_call::<HerdrTab>(&[
        "tab",
        "create",
        "--workspace",
        &workspace_id,
        "--cwd",
        &t.folder,
        "--label",
        &tab_label,
        "--focus",
    ])?;
    if tab.tab.id.is_empty() {
        return Err(herdr_bad_response(&res.stdout));
    }

    // The reply to tab create doesn't carry a pane id that can be used yet: it is read back.
    let mut pane_id = String::new();
    let mut attempt = 0;
    while attempt < HERDR_PANE_TRIES && pane_id.is_empty() {
        let res = herdr_run(&["pane", "list", "--workspace", &workspace_id])
            .map_err(|err| herdr_start_error(&err))?;
        if res.exit_code == 0
            && let Ok(panes) = unmarshal::<HerdrPanes>(&res.stdout)
        {
            for p in &panes.result.panes {
                if p.tab_id == tab.tab.id && !p.pane_id.is_empty() {
                    pane_id = p.pane_id.clone();
                    break;
                }
            }
        }
        if pane_id.is_empty() && attempt < HERDR_PANE_TRIES - 1 {
            std::thread::sleep(herdr_pane_wait());
        }
        attempt += 1;
    }
    if pane_id.is_empty() {
        return Err("couldn't resolve the new tab's pane".into());
    }

    progress(&herdr_run_progress(t));
    let line = herdr_launch_line(t, claude_command);
    let res = herdr_run(&["pane", "run", &pane_id, &line]).map_err(|err| herdr_start_error(&err))?;
    if res.exit_code != 0 {
        return Err(herdr_failure(&res));
    }
    Ok((workspace_label, tab_label))
}

/// herdr_run_progress is the last step's text (HerdrService.runProgress).
pub fn herdr_run_progress(t: &HerdrTarget) -> String {
    if t.is_worktree {
        return format!("Opening worktree '{}' + starting Claude…", prj_path_base(&t.folder));
    }
    if t.has_git {
        let slug = worktree_slug(&t.tab_name);
        if !slug.is_empty() {
            return format!("Creating worktree '{slug}' + starting Claude…");
        }
        return "Creating a new worktree + starting Claude…".to_string();
    }
    format!("Starting Claude in {}…", t.project_name)
}

/// herdr_launch_line is the shell line `herdr pane run` executes in the tab
/// (HerdrService.launchLine): in a linked worktree, or a root without git, claude runs in the
/// folder; in a root with git the branch is brought up to date and claude starts a worktree.
pub fn herdr_launch_line(t: &HerdrTarget, claude_command: &str) -> String {
    let cd = format!("cd {}", shell_quote(&t.folder));
    if t.is_worktree || !t.has_git {
        return format!("{cd} && {claude_command}");
    }
    let mut worktree_arg = "--worktree".to_string();
    let slug = worktree_slug(&t.tab_name);
    if !slug.is_empty() {
        worktree_arg += &format!(" {}", shell_quote(&slug));
    }
    format!("{cd} && git fetch --all --prune && git pull --ff-only ; {claude_command} {worktree_arg}")
}

/// shell_quote single-quotes s for a POSIX shell.
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// worktree_slug turns a tab name into a name git takes for a worktree and its branch
/// (HerdrService.worktreeSlug): letters, digits, '.', '_' and '-' stay, runs of anything else
/// become one '-', the ends are trimmed, and 40 characters are kept.
pub fn worktree_slug(name: &str) -> String {
    let mut slug = String::new();
    for r in name.chars() {
        if r.is_ascii_alphanumeric() || r == '.' || r == '_' || r == '-' {
            slug.push(r);
        } else {
            slug.push('-');
        }
    }
    while slug.contains("--") {
        slug = slug.replace("--", "-");
    }
    let mut slug = slug.trim_matches(|c| c == '-' || c == '.' || c == '_').to_string();
    if slug.len() > 40 {
        // Only ASCII is left, so every byte is a character.
        slug.truncate(40);
    }
    slug
}

/// Zed's bundle identifiers, the released build first (ExternalEditor.Kind.bundleIdentifiers),
/// and the name each build's app has in an Applications folder.
pub const ZED_BUILDS: [[&str; 2]; 4] = [
    ["dev.zed.Zed", "Zed.app"],
    ["dev.zed.Zed-Preview", "Zed Preview.app"],
    ["dev.zed.Zed-Nightly", "Zed Nightly.app"],
    ["dev.zed.Zed-Dev", "Zed Dev.app"],
];

/// find_zed is ExternalEditor.detect: the app of the first build that is installed, or "".
/// lookup resolves a bundle identifier to an app, and exists checks a path.
pub fn find_zed(lookup: &dyn Fn(&str) -> String, exists: &dyn Fn(&str) -> bool) -> String {
    let home_apps = prj_path_join(&[&get_home_dir(), "Applications"]);
    for build in ZED_BUILDS {
        let app = lookup(build[0]);
        if !app.is_empty() {
            return app;
        }
        for dir in ["/Applications", home_apps.as_str()] {
            let app = prj_path_join(&[dir, build[1]]);
            if exists(&app) {
                return app;
            }
        }
    }
    String::new()
}

/// DETECT_ZED finds the Zed app on this Mac. Replaced in tests.
pub static DETECT_ZED: Seam<dyn Fn() -> String + Send + Sync> = Seam::new(|| Arc::new(detect_zed_default));

/// detect_zed calls DETECT_ZED.
pub fn detect_zed() -> String {
    (DETECT_ZED.get())()
}

fn detect_zed_default() -> String {
    find_zed(&spotlight_app, &path_exists)
}

/// spotlight_app asks Spotlight for the app with a bundle identifier, which is how the app's
/// NSWorkspace lookup is reached from a command line. "" when it has none or doesn't answer.
pub fn spotlight_app(bundle_id: &str) -> String {
    let query = format!("kMDItemCFBundleIdentifier == '{bundle_id}'");
    let Some((out, status)) =
        prj_output_within("mdfind", &[&query], Duration::from_secs(2), Duration::from_millis(100))
    else {
        return String::new();
    };
    if !status.success() {
        return String::new();
    }
    for line in String::from_utf8_lossy(&out).split('\n') {
        let line = line.trim();
        if line.ends_with(".app") && path_exists(line) {
            return line.to_string();
        }
    }
    String::new()
}

/// LAUNCH_ZED opens folder in a new Zed window with the CLI inside the app
/// (ExternalEditor.open), or hands it to the app when the CLI is missing or doesn't start.
/// Replaced in tests.
#[allow(clippy::type_complexity)]
pub static LAUNCH_ZED: Seam<dyn Fn(&str, &str) -> Res<()> + Send + Sync> =
    Seam::new(|| Arc::new(launch_zed_default));

/// launch_zed calls LAUNCH_ZED.
pub fn launch_zed(app: &str, folder: &str) -> Res<()> {
    (LAUNCH_ZED.get())(app, folder)
}

fn launch_zed_default(app: &str, folder: &str) -> Res<()> {
    use std::os::unix::fs::PermissionsExt;
    let cli = prj_path_join(&[app, "Contents", "MacOS", "cli"]);
    if let Ok(info) = std::fs::metadata(&cli)
        && !info.is_dir()
        && info.permissions().mode() & 0o111 != 0
        && let Ok(mut child) = prj_quiet_command(&cli).args(["--new", folder]).spawn()
    {
        std::thread::spawn(move || {
            let _ = child.wait();
        }); // it signals the editor and exits
        return Ok(());
    }
    prj_run("open", &["-a", app, folder])
}

/// PATH_EXISTS reports whether something is at path. Replaced in tests.
pub static PATH_EXISTS: Seam<dyn Fn(&str) -> bool + Send + Sync> =
    Seam::new(|| Arc::new(path_exists_default));

/// path_exists calls PATH_EXISTS.
pub fn path_exists(path: &str) -> bool {
    (PATH_EXISTS.get())(path)
}

fn path_exists_default(path: &str) -> bool {
    std::fs::metadata(path).is_ok()
}

/// OPEN_FOLDER opens a folder in Finder, showing its contents. Replaced in tests.
#[allow(clippy::type_complexity)]
pub static OPEN_FOLDER: Seam<dyn Fn(&str) -> Res<()> + Send + Sync> =
    Seam::new(|| Arc::new(open_folder_default));

/// open_folder calls OPEN_FOLDER.
pub fn open_folder(path: &str) -> Res<()> {
    (OPEN_FOLDER.get())(path)
}

fn open_folder_default(path: &str) -> Res<()> {
    prj_run("open", &[path])
}

/// CHOOSE_PROJECT_FOLDER shows the macOS folder chooser with the app's panel message and
/// returns the chosen folder: empty when the user cancels. Replaced in tests.
pub static CHOOSE_PROJECT_FOLDER: Seam<dyn Fn() -> Res<String> + Send + Sync> =
    Seam::new(|| Arc::new(choose_project_folder_default));

/// choose_project_folder calls CHOOSE_PROJECT_FOLDER.
pub fn choose_project_folder() -> Res<String> {
    (CHOOSE_PROJECT_FOLDER.get())()
}

fn choose_project_folder_default() -> Res<String> {
    let (out, err) = prj_combined_output(
        "osascript",
        &[
            "-e",
            "on run argv",
            "-e",
            "tell current application to activate",
            "-e",
            "set f to choose folder with prompt (item 1 of argv)",
            "-e",
            "return POSIX path of f",
            "-e",
            "end run",
            "Choose a project folder (a git repo with worktrees, or any folder)",
        ],
    );
    let mut text = String::from_utf8_lossy(&out).trim().to_string();
    match err {
        None => {
            // AppleScript ends a folder's path with a slash; jacad keys the project by the path
            // without it, as the app's panel gives it.
            if text.len() > 1 {
                text = text.trim_end_matches('/').to_string();
            }
            Ok(text)
        }
        Some(_) if text.contains("-128") => Ok(String::new()), // userCanceledErr
        Some(_) if !text.is_empty() => Err(text.into()),
        Some(err) => Err(err),
    }
}

/// prj_output_within runs a command and returns its stdout and exit status, or None when it
/// can't start or doesn't end within timeout (it is killed then). Its output is waited for
/// wait_delay more once it has exited (Go's CommandContext with WaitDelay; Rust only).
fn prj_output_within(
    name: &str,
    args: &[&str],
    timeout: Duration,
    wait_delay: Duration,
) -> Option<(Vec<u8>, std::process::ExitStatus)> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::Instant;
    let mut child = Command::new(name)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take();
    let (tx, rx) = crossbeam_channel::bounded::<Vec<u8>>(1);
    std::thread::spawn(move || {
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
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(2)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let out = rx.recv_timeout(wait_delay).ok()?;
    Some((out, status))
}

/// prj_combined_output runs a command and returns what it printed and why it failed, as Go's
/// CombinedOutput does: stdout and stderr share one pipe, so the output keeps the order the
/// command wrote it in, and a command that can't start gets exec's error text (Rust only).
pub(crate) fn prj_combined_output(name: &str, args: &[&str]) -> (Vec<u8>, Option<AnyError>) {
    let args: Vec<std::ffi::OsString> = args.iter().map(|a| a.into()).collect();
    crate::cloudhome_login::combined_output(name, &args)
}

/// prj_quiet_command is Go's exec.Command with nil Stdin, Stdout and Stderr: all three go to
/// /dev/null, so the command can't write over the pane's frame or read its keys (Rust only).
pub(crate) fn prj_quiet_command(name: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    use std::process::Stdio;
    let mut cmd = std::process::Command::new(name);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    cmd
}

/// prj_run runs a command to its end, as Go's Run: an error for one that can't start or fails
/// (Rust only).
pub(crate) fn prj_run(name: &str, args: &[&str]) -> Res<()> {
    crate::cloudhome_login::run_quiet(name, args)
}

#[cfg(test)]
mod quiet_command_tests {
    use super::*;

    // Go's exec.Command(...).Run() and Start() with nil streams connect the child's stdin, stdout
    // and stderr to /dev/null. The child copies them to fds 4-6 (a command substitution replaces
    // fd 1) and compares each one's device with /dev/null's. stat with no file reads its stdin.
    const ALL_DEV_NULL: &str = r#"exec 4<&0 5>&1 6>&2
n=$(stat -f %r /dev/null)
for fd in 4 5 6; do [ "$(stat -f %r <&$fd)" = "$n" ] || exit 1; done"#;

    #[test]
    fn prj_run_sends_the_streams_to_dev_null() {
        assert!(prj_run("sh", &["-c", ALL_DEV_NULL]).is_ok());
    }

    #[test]
    fn prj_quiet_command_sends_the_streams_to_dev_null() {
        let mut child = prj_quiet_command("sh").args(["-c", ALL_DEV_NULL]).spawn().unwrap();
        assert!(child.wait().unwrap().success());
    }
}
