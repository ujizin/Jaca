//! jaca-herdr is Jaca's Herdr plugin binary: Jaca areas as Herdr panes and actions, all served by
//! the jacad daemon over its Unix socket. See ../README.md.
//!
//! The modules keep the Go plugin's files, one module per file, and share one namespace the way
//! a Go package does: every module's public items are re-exported here, and each module reads
//! the others through `use crate::*`.

// println! and eprintln! write unbuffered, as Go's fmt.Print to os.Stdout and os.Stderr does.
// A closed pipe on stdout or stderr ends the process with SIGPIPE, as in Go, where std's
// macros panic. Defined before the modules so their textual scope covers every module.
macro_rules! println {
    ($($arg:tt)*) => {
        $crate::go_print_std(1, &format!("{}\n", format_args!($($arg)*)))
    };
}
macro_rules! eprintln {
    ($($arg:tt)*) => {
        $crate::go_print_std(2, &format!("{}\n", format_args!($($arg)*)))
    };
}

mod cloud;
mod cloudfeed;
mod cloudhome_login;
mod cloudhome_lognames;
mod cloudhome_sheets;
mod cloudhome_view;
mod cloudquery;
mod cloudsession;
mod cloudsession_bar;
mod cloudsession_detail;
mod cloudsession_popups;
mod cloudsession_sql;
mod cloudshared;
mod cloudwire;
mod curl;
mod database;
mod databasejson;
mod devices;
pub mod go_json;
pub mod go_regex;
pub mod go_time;
mod go_url;
mod gradle;
mod herdrtheme;
mod herdrthemes;
mod logcopy;
mod logfilter;
mod logformat;
mod logs;
mod net;
mod netmode;
mod netwire;
mod overridematch;
mod overrides;
mod overrideseed;
mod overridesfile;
mod overrideshadow;
mod overridesui;
mod projects;
mod projectsherdr;
mod projectssheets;
mod projectswire;
mod rpc;
mod support;
mod term;
mod textarea;
mod tools;
mod ui;
mod xcode;

#[cfg(test)]
mod tests;

pub use cloud::*;
pub use cloudfeed::*;
pub use cloudhome_login::*;
pub use cloudhome_lognames::*;
pub use cloudhome_sheets::*;
pub use cloudhome_view::*;
pub use cloudquery::*;
pub use cloudsession::*;
pub use cloudsession_bar::*;
pub use cloudsession_detail::*;
pub use cloudsession_popups::*;
pub use cloudsession_sql::*;
pub use cloudshared::*;
pub use cloudwire::*;
pub use curl::*;
pub use database::*;
pub use databasejson::*;
pub use devices::*;
pub use go_url::*;
pub use gradle::*;
pub use herdrtheme::*;
pub use herdrthemes::*;
pub use logcopy::*;
pub use logfilter::*;
pub use logformat::*;
pub use logs::*;
pub use net::*;
pub use netmode::*;
pub use netwire::*;
pub use overridematch::*;
pub use overrides::*;
pub use overrideseed::*;
pub use overridesfile::*;
pub use overrideshadow::*;
pub use overridesui::*;
pub use projects::*;
pub use projectsherdr::*;
pub use projectssheets::*;
pub use projectswire::*;
pub use rpc::*;
pub use support::*;
pub use term::*;
pub use textarea::*;
pub use tools::*;
pub use ui::*;
pub use xcode::*;

use std::time::Duration;

use serde::{Deserialize, Serialize};

const USAGE: &str = "usage: jaca-herdr ensure
       jaca-herdr pane tools|gradle|xcode|devices|logs|network|database|cloud|projects
       jaca-herdr action gradle-kill-all
       jaca-herdr action projects-clear-cache";

fn main() {
    // Go's os.Args holds any bytes. An argument that is not UTF-8 matches no command word, and
    // the focus-tab tab id goes on to herdr byte for byte.
    let os_args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    term::drop_go_ignored_signals();
    std::process::exit(run_command(&os_args));
}

/// run_command runs the command that main's arguments name and returns the exit code.
fn run_command(os_args: &[std::ffi::OsString]) -> i32 {
    let args: Vec<&str> = os_args.iter().map(|a| a.to_str().unwrap_or("\u{FFFD}")).collect();
    match args.as_slice() {
        [] => usage_exit(),
        ["ensure", ..] => match ensure_daemon() {
            Ok(()) => 0,
            Err(e) => {
                // Go prints the error's bytes as they are, invalid UTF-8 included.
                match e.downcast_ref::<rpc::RawTextError>() {
                    Some(raw) => {
                        use std::io::Write;
                        let mut line = b"jaca: ".to_vec();
                        line.extend_from_slice(raw.raw());
                        line.push(b'\n');
                        let _ = std::io::stderr().write_all(&line);
                    }
                    None => eprintln!("jaca: {e}"),
                }
                1
            }
        },
        // Internal: started by a picker, see focus_tab_after_exit.
        ["focus-tab", _, pid] => match pid.parse::<i64>() {
            Ok(pid) => focus_tab_when_gone(os_args.get(1).map(|a| a.as_os_str()).unwrap_or_default(), pid),
            Err(_) => usage_exit(),
        },
        ["pane", "gradle"] => run_gradle_pane(),
        ["pane", "xcode"] => run_xcode_pane(),
        ["pane", "tools"] => run_tools_pane(),
        ["pane", "devices"] => run_devices_pane(),
        ["pane", "logs"] => run_logs_pane(),
        ["pane", "network"] => run_network_pane(),
        ["pane", "database"] => run_database_pane(),
        ["pane", "cloud"] => run_cloud_pane(),
        ["pane", "projects"] => run_projects_pane(),
        ["action", "gradle-kill-all"] => kill_all_gradle(),
        ["action", "projects-clear-cache"] => clear_worktree_cache(),
        _ => usage_exit(),
    }
}

fn usage_exit() -> i32 {
    eprintln!("{USAGE}");
    2
}

/// kill_all_gradle kills every running Gradle daemon, reporting each result on stdout (Herdr
/// keeps it in the plugin log).
fn kill_all_gradle() -> i32 {
    let c = match dial() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("jaca: {e}");
            return 1;
        }
    };
    let code = (|| {
        let list: Vec<GradleDaemon> = match c.call("gradle.list", ()) {
            Ok(list) => list,
            Err(e) => {
                eprintln!("jaca: {e}");
                return 1;
            }
        };
        let mut failed = 0;
        for d in &list {
            match c.call::<bool>("gradle.kill", serde_json::json!({ "pid": d.pid })) {
                Ok(true) => println!("Killed {}", d.pid),
                _ => {
                    failed += 1;
                    println!("Couldn't kill {}", d.pid);
                }
            }
        }
        if failed > 0 { 1 } else { 0 }
    })();
    c.close();
    code
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectCheckout {
    #[serde(rename = "path")]
    pub path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Project {
    #[serde(rename = "path")]
    pub path: String,
    #[serde(rename = "checkouts")]
    pub checkouts: Vec<ProjectCheckout>,
}

/// clear_worktree_cache clears build caches for the checkout Herdr's context points at: the
/// workspace's worktree, else the focused pane's directory. The same work as the Projects area's
/// clear-cache action in the app.
fn clear_worktree_cache() -> i32 {
    let ctx = read_herdr_context();
    let target = match &ctx.worktree {
        Some(w) if !w.checkout_path.is_empty() => w.checkout_path.clone(),
        _ if !ctx.focused_pane_cwd.is_empty() => ctx.focused_pane_cwd.clone(),
        _ => ctx.workspace_cwd.clone(),
    };
    if target.is_empty() {
        eprintln!("jaca: no worktree or directory in the Herdr context");
        return 1;
    }

    let c = match dial() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("jaca: {e}");
            return 1;
        }
    };
    let code = (|| {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct State {
            #[serde(rename = "projects")]
            projects: Vec<Project>,
        }
        let state: State = match c.call("projects.state", ()) {
            Ok(state) => state,
            Err(e) => {
                eprintln!("jaca: {e}");
                return 1;
            }
        };
        let (pid, cid) = find_checkout(&state.projects, &target);
        if cid.is_empty() {
            eprintln!("jaca: {target} is not a checkout Jaca knows");
            return 1;
        }
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Outcome {
            #[serde(rename = "name")]
            name: String,
            #[serde(rename = "freedMB")]
            freed_mb: i64,
            #[serde(rename = "error")]
            error: Option<String>,
        }
        let outcome: Option<Outcome> = match c.call_timeout(
            "projects.clearCache",
            serde_json::json!({ "project": pid, "checkout": cid }),
            Duration::from_secs(600),
        ) {
            Ok(outcome) => outcome,
            Err(e) => {
                eprintln!("jaca: {e}");
                return 1;
            }
        };
        let Some(outcome) = outcome else {
            eprintln!("jaca: already cleaning, or the checkout is gone");
            return 1;
        };
        // The same messages as ProjectsModel.clearCache.
        if let Some(msg) = outcome.error {
            let msg: String = msg.chars().take(50).collect();
            println!("Clean failed · {msg}");
            return 1;
        }
        println!("Freed {} · {}", format_size(outcome.freed_mb), outcome.name);
        0
    })();
    c.close();
    code
}

/// find_checkout returns the project and checkout ids for the checkout containing path (the
/// longest matching checkout path wins, so a worktree beats its parent repo).
pub fn find_checkout(projects: &[Project], path: &str) -> (String, String) {
    let (mut best_p, mut best_c) = (String::new(), String::new());
    for p in projects {
        for c in &p.checkouts {
            let inside = path == c.path
                || (path.len() > c.path.len()
                    && path.as_bytes().starts_with(format!("{}/", c.path).as_bytes()));
            if inside && c.path.len() > best_c.len() {
                best_p = p.path.clone();
                best_c = c.path.clone();
            }
        }
    }
    (best_p, best_c)
}

/// format_size matches formatSize in Sources/Core/Worktrees/Worktree.swift.
pub fn format_size(mb: i64) -> String {
    if mb >= 1024 {
        return format!("{:.2} GB", mb as f64 / 1024.0);
    }
    format!("{mb} MB")
}

#[cfg(test)]
mod main_tests {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    // Go's os.Args takes any bytes: a non-UTF-8 argument prints the usage and exits 2, where
    // std::env::args panicked.
    #[test]
    fn a_non_utf8_argument_prints_the_usage() {
        let bad = || OsString::from_vec(vec![0xff]);
        assert_eq!(super::run_command(&[bad()]), 2);
        assert_eq!(super::run_command(&[OsString::from("pane"), bad()]), 2);
        assert_eq!(super::run_command(&[OsString::from("focus-tab"), bad(), bad()]), 2);
    }
}
