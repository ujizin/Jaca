//! Port of projectsherdr_test.go.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::*;
use crate::*;

/// HerdrLaunch is what a launch ran and reported (Go's launchWith results).
pub struct HerdrLaunch {
    pub calls: Vec<Vec<String>>,
    pub progress: Vec<String>,
    pub workspace: String,
    pub tab: String,
    pub err: Option<AnyError>,
}

/// launch_with runs herdr_launch against a fake herdr and returns what it ran and reported.
pub fn launch_with(target: &HerdrTarget, reply: Arc<HerdrRunFn>) -> HerdrLaunch {
    let fake = Arc::new(Mutex::new(HerdrFake { calls: Vec::new(), reply: Some(reply) }));
    let run = Arc::clone(&fake);
    let _run = HERDR_RUN.set(Arc::new(move |args: &[&str]| lock(&run).run(args)));
    let saved_wait = put_herdr_pane_wait(Duration::ZERO);
    let mut progress = Vec::new();
    let r = herdr_launch(target, DEFAULT_HERDR_COMMAND, &mut |msg: &str| progress.push(msg.to_string()));
    put_herdr_pane_wait(saved_wait);
    let calls = lock(&fake).calls.clone();
    let (workspace, tab, err) = match r {
        Ok((workspace, tab)) => (workspace, tab, None),
        Err(err) => (String::new(), String::new(), Some(err)),
    };
    HerdrLaunch { calls, progress, workspace, tab, err }
}

fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

fn calls_of(calls: &[&[&str]]) -> Vec<Vec<String>> {
    calls.iter().map(|call| strings(call)).collect()
}

/// A project root that is a git repo, with no Space yet: the Space is created, and claude
/// starts a worktree named after the tab on the branch brought up to date.
#[test]
fn herdr_launch_project_root_with_git() {
    let target = HerdrTarget {
        project_root: "/Users/dev/workspace/jaca/".to_string(),
        project_name: "jaca".to_string(),
        folder: "/Users/dev/workspace/jaca".to_string(),
        has_git: true,
        tab_name: "Fix: login flicker!".to_string(),
        ..Default::default()
    };
    let lists = Arc::new(Mutex::new(0));
    let reply = herdr_replies(
        r#"{"workspace_id":"ws_other","label":"site","worktree":{"repo_root":"/Users/dev/workspace/site","checkout_path":"/Users/dev/workspace/site"}},{"workspace_id":"ws_plain","label":null}"#,
    );
    let l = Arc::clone(&lists);
    let got = launch_with(
        &target,
        Arc::new(move |args: &[&str]| {
            if args.first() == Some(&"pane") && args.get(1) == Some(&"list") {
                // The tab's pane is not listed at first.
                let mut lists = lock(&l);
                *lists += 1;
                if *lists < 3 {
                    return Ok(HerdrResult {
                        stdout: r#"{"result":{"panes":[{"pane_id":"pane_1","tab_id":"tab_1"}]}}"#.to_string(),
                        ..Default::default()
                    });
                }
            }
            reply(args)
        }),
    );
    if let Some(err) = &got.err {
        panic!("{err}");
    }
    let want = calls_of(&[
        &["workspace", "list"],
        &["workspace", "create", "--cwd", "/Users/dev/workspace/jaca", "--label", "jaca", "--focus"],
        &[
            "tab",
            "create",
            "--workspace",
            "ws_new",
            "--cwd",
            "/Users/dev/workspace/jaca",
            "--label",
            "Fix: login flicker!",
            "--focus",
        ],
        &["pane", "list", "--workspace", "ws_new"],
        &["pane", "list", "--workspace", "ws_new"],
        &["pane", "list", "--workspace", "ws_new"],
        &[
            "pane",
            "run",
            "pane_9",
            "cd '/Users/dev/workspace/jaca' && git fetch --all --prune && git pull --ff-only ; claude --permission-mode bypassPermissions --worktree 'Fix-login-flicker'",
        ],
    ]);
    assert_eq!(got.calls, want, "herdr ran");
    let want_progress = strings(&[
        "Finding Herdr Space for jaca…",
        "Creating Herdr Space 'jaca'…",
        "Creating tab 'Fix: login flicker!' in Herdr…",
        "Creating worktree 'Fix-login-flicker' + starting Claude…",
    ]);
    assert_eq!(got.progress, want_progress, "progress");
    assert!(
        got.workspace == "jaca" && got.tab == "Fix: login flicker!",
        "launched in {}/{}",
        got.workspace,
        got.tab
    );
}

/// A project root without git, in a Space found by its label: claude runs in the folder.
#[test]
fn herdr_launch_project_root_without_git() {
    let target = HerdrTarget {
        project_root: "/Users/dev/my notes".to_string(),
        project_name: "my notes".to_string(),
        folder: "/Users/dev/my notes".to_string(),
        tab_name: "plan".to_string(),
        ..Default::default()
    };
    let got = launch_with(
        &target,
        herdr_replies(
            r#"{"workspace_id":"ws_a","label":"other"},{"workspace_id":"ws_notes","label":"my notes"},{"workspace_id":"ws_b","label":"my notes"}"#,
        ),
    );
    if let Some(err) = &got.err {
        panic!("{err}");
    }
    let want = calls_of(&[
        &["workspace", "list"],
        &["workspace", "focus", "ws_notes"],
        &[
            "tab",
            "create",
            "--workspace",
            "ws_notes",
            "--cwd",
            "/Users/dev/my notes",
            "--label",
            "plan",
            "--focus",
        ],
        &["pane", "list", "--workspace", "ws_notes"],
        &["pane", "run", "pane_9", "cd '/Users/dev/my notes' && claude --permission-mode bypassPermissions"],
    ]);
    assert_eq!(got.calls, want, "herdr ran");
    let want_progress = strings(&[
        "Finding Herdr Space for my notes…",
        "Creating tab 'plan' in Herdr…",
        "Starting Claude in my notes…",
    ]);
    assert_eq!(got.progress, want_progress, "progress");
    assert!(got.workspace == "my notes" && got.tab == "plan", "launched in {}/{}", got.workspace, got.tab);
}

/// A linked worktree, in the Space of its repo: claude runs in the worktree as it is. The
/// Space keeps the label Herdr has for it, and one without a label reads as the project.
#[test]
fn herdr_launch_worktree() {
    let folder = "/Users/dev/workspace/jaca/.claude/worktrees/it's-here";
    let target = HerdrTarget {
        project_root: "/Users/dev/workspace/jaca".to_string(),
        project_name: "jaca".to_string(),
        folder: folder.to_string(),
        is_worktree: true,
        has_git: true,
        tab_name: "review".to_string(),
    };
    for (workspaces, label) in [
        (
            r#"{"workspace_id":"ws_1","label":"Jaca app","worktree":{"repo_root":"/Users/dev/workspace/jaca","checkout_path":"/elsewhere"}}"#,
            "Jaca app",
        ),
        (r#"{"workspace_id":"ws_1","worktree":{"checkout_path":"/Users/dev/workspace/jaca"}}"#, "jaca"),
    ] {
        let got = launch_with(&target, herdr_replies(workspaces));
        if let Some(err) = &got.err {
            panic!("{err}");
        }
        let want = calls_of(&[
            &["workspace", "list"],
            &["workspace", "focus", "ws_1"],
            &["tab", "create", "--workspace", "ws_1", "--cwd", folder, "--label", "review", "--focus"],
            &["pane", "list", "--workspace", "ws_1"],
            &[
                "pane",
                "run",
                "pane_9",
                r#"cd '/Users/dev/workspace/jaca/.claude/worktrees/it'\''s-here' && claude --permission-mode bypassPermissions"#,
            ],
        ]);
        assert_eq!(got.calls, want, "herdr ran");
        let want_progress = strings(&[
            "Finding Herdr Space for jaca…",
            "Creating tab 'review' in Herdr…",
            "Opening worktree 'it's-here' + starting Claude…",
        ]);
        assert_eq!(got.progress, want_progress, "progress");
        assert!(got.workspace == label && got.tab == "review", "launched in {}/{}", got.workspace, got.tab);
    }
}

type HerdrReply = fn() -> Res<HerdrResult>;

/// Each way a launch fails, with the app's reason.
#[test]
fn herdr_launch_failures() {
    let target = HerdrTarget {
        project_root: "/r".to_string(),
        project_name: "r".to_string(),
        folder: "/r".to_string(),
        has_git: true,
        ..Default::default()
    };
    let failing = |command: &'static str, reply: HerdrReply| -> Arc<HerdrRunFn> {
        let ok = herdr_replies("");
        Arc::new(move |args: &[&str]| {
            let key =
                format!("{} {}", args.first().copied().unwrap_or(""), args.get(1).copied().unwrap_or(""));
            if key == command {
                return reply();
            }
            ok(args)
        })
    };
    let cases: Vec<(&str, Arc<HerdrRunFn>, String)> = vec![
        (
            "no herdr",
            failing("workspace list", || Err(std::io::Error::from(std::io::ErrorKind::NotFound).into())),
            "herdr CLI not found".to_string(),
        ),
        (
            "herdr can't start",
            failing("workspace list", || Err("permission denied".into())),
            "launch failed".to_string(),
        ),
        (
            "stderr",
            failing("workspace list", || {
                Ok(HerdrResult {
                    stderr: " server is not running\n".to_string(),
                    stdout: "ignored".to_string(),
                    exit_code: 1,
                })
            }),
            "server is not running".to_string(),
        ),
        (
            "stdout",
            failing("workspace create", || {
                Ok(HerdrResult { stdout: "label taken\n".to_string(), exit_code: 1, ..Default::default() })
            }),
            "label taken".to_string(),
        ),
        (
            "exit code",
            failing("pane run", || Ok(HerdrResult { exit_code: 2, ..Default::default() })),
            "herdr exited with code 2".to_string(),
        ),
        (
            "not JSON",
            failing("tab create", || Ok(HerdrResult { stdout: "<html>".to_string(), ..Default::default() })),
            "Unexpected herdr response: <html>".to_string(),
        ),
        (
            "no id",
            failing("workspace create", || {
                Ok(HerdrResult { stdout: r#"{"result":{}}"#.to_string(), ..Default::default() })
            }),
            r#"Unexpected herdr response: {"result":{}}"#.to_string(),
        ),
        (
            "a long reply",
            failing("workspace list", || Ok(HerdrResult { stdout: "é".repeat(300), ..Default::default() })),
            format!("Unexpected herdr response: {}", "é".repeat(200)),
        ),
        (
            "no pane",
            failing("pane list", || {
                Ok(HerdrResult { stdout: r#"{"result":{"panes":[]}}"#.to_string(), ..Default::default() })
            }),
            "couldn't resolve the new tab's pane".to_string(),
        ),
        (
            "pane list fails",
            failing("pane list", || Ok(HerdrResult { exit_code: 1, ..Default::default() })),
            "couldn't resolve the new tab's pane".to_string(),
        ),
    ];
    for (name, reply, want) in cases {
        let got = launch_with(&target, reply);
        let err = got.err.as_ref().map(|e| e.to_string());
        assert_eq!(err.as_deref(), Some(want.as_str()), "{name}");
        if name.starts_with("no pane") || name == "pane list fails" {
            let lists = got.calls.iter().filter(|call| call[0] == "pane" && call[1] == "list").count() as i64;
            assert_eq!(lists, HERDR_PANE_TRIES, "{name}: looked for the pane");
        }
        if let Some(last) = got.calls.last() {
            assert!(
                !(got.err.is_some() && name != "exit code" && last[0] == "pane" && last[1] == "run"),
                "{name}: the line ran after a failure: {:?}",
                got.calls
            );
        }
    }
}

#[test]
fn herdr_launch_line_test() {
    // No tab name: the tab is named after the folder, and claude names the worktree.
    let target = HerdrTarget {
        project_root: "/r/app".to_string(),
        project_name: "app".to_string(),
        folder: "/r/app".to_string(),
        has_git: true,
        ..Default::default()
    };
    assert_eq!(
        herdr_launch_line(&target, "claude"),
        "cd '/r/app' && git fetch --all --prune && git pull --ff-only ; claude --worktree",
        "line"
    );
    assert_eq!(herdr_run_progress(&target), "Creating a new worktree + starting Claude…", "progress");
    let got = launch_with(&target, herdr_replies(""));
    assert!(
        got.err.is_none()
            && got.tab == "app"
            && got.progress.get(2).map(String::as_str) == Some("Creating tab 'app' in Herdr…"),
        "tab {}, progress {:?}, {:?}",
        got.tab,
        got.progress,
        got.err.as_ref().map(|e| e.to_string())
    );
    let cases: HashMap<String, String> = [
        ("fix login flicker".to_string(), "fix-login-flicker".to_string()),
        ("  Fix: the / bug!!  ".to_string(), "Fix-the-bug".to_string()),
        ("..hidden_file.v2-".to_string(), "hidden_file.v2".to_string()),
        ("日本語".to_string(), String::new()),
        ("a--b".to_string(), "a-b".to_string()),
        ("ab".repeat(40), "ab".repeat(20)),
        (String::new(), String::new()),
    ]
    .into_iter()
    .collect();
    for (name, want) in &cases {
        assert_eq!(&worktree_slug(name), want, "worktreeSlug({})", go_quote(name));
    }
    assert_eq!(shell_quote("it's"), r"'it'\''s'", "shellQuote");
}

/// HomeGuard puts back the home directory when it is dropped (Go's t.Cleanup).
struct HomeGuard(String);

impl Drop for HomeGuard {
    fn drop(&mut self) {
        put_home_dir(&self.0);
    }
}

/// Zed is the first installed build, the released one first, found by its bundle identifier
/// or in an Applications folder.
#[test]
fn find_zed_test() {
    let _home = HomeGuard(put_home_dir("/Users/dev"));
    let none = |_: &str| String::new();
    let nowhere = |_: &str| false;
    assert_eq!(find_zed(&none, &nowhere), "", "with no Zed");
    let by_id = |id: &str| match id {
        "dev.zed.Zed-Preview" => "/Apps/Zed Preview.app".to_string(),
        "dev.zed.Zed-Dev" => "/Apps/Zed Dev.app".to_string(),
        _ => String::new(),
    };
    assert_eq!(find_zed(&by_id, &nowhere), "/Apps/Zed Preview.app", "by bundle identifier");
    let in_home = |path: &str| path == "/Users/dev/Applications/Zed.app";
    assert_eq!(
        find_zed(&by_id, &in_home),
        "/Users/dev/Applications/Zed.app",
        "the released build in ~/Applications"
    );
}

/// herdr_run_exec_command_lookup_test: herdr is looked up in $PATH as exec.Command does. A
/// non-executable file or a directory named herdr is skipped, so the CLI is not found; one found
/// through a relative $PATH entry is refused (exec.ErrDot) and does not run.
#[test]
fn herdr_run_exec_command_lookup_test() {
    use std::os::unix::fs::PermissionsExt;
    let dir = test_temp_dir();
    let nxf = dir.join("nxf");
    std::fs::create_dir_all(&nxf).unwrap();
    std::fs::write(nxf.join("herdr"), "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(nxf.join("herdr"), std::fs::Permissions::from_mode(0o644)).unwrap();
    let nx = dir.join("nx");
    std::fs::create_dir_all(nx.join("herdr")).unwrap();
    let cwd = dir.join("cwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let marker = dir.join("ran");
    std::fs::write(cwd.join("herdr"), format!("#!/bin/sh\ntouch '{}'\necho RAN\n", marker.display()))
        .unwrap();
    std::fs::set_permissions(cwd.join("herdr"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let _bin = EnvGuard::unset("HERDR_BIN_PATH");
    {
        let _path = EnvGuard::set("PATH", &format!("{}:{}:/usr/bin:/bin", nxf.display(), nx.display()));
        let err = herdr_run(&["workspace", "list"]).unwrap_err();
        assert_eq!(err.to_string(), r#"exec: "herdr": executable file not found in $PATH"#);
        assert_eq!(herdr_start_error(&err).to_string(), "herdr CLI not found");
    }
    {
        let rel = cwd.strip_prefix("/").unwrap();
        let _path = EnvGuard::set(
            "PATH",
            &format!("../../../../../../../../../../../{}:/usr/bin:/bin", rel.display()),
        );
        let err = herdr_run(&["workspace", "list"]).unwrap_err();
        assert_eq!(
            err.to_string(),
            r#"exec: "herdr": cannot run executable found relative to current directory"#
        );
        assert_eq!(herdr_start_error(&err).to_string(), "launch failed");
        assert!(!marker.exists(), "./herdr ran");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// herdr_run_reads_invalid_utf8_as_go_test: a reply that is not JSON and has invalid UTF-8 reads
/// one U+FFFD per invalid byte, as Go's []rune does, so the toast keeps 200 of them.
#[test]
fn herdr_run_reads_invalid_utf8_as_go_test() {
    use std::os::unix::fs::PermissionsExt;
    let dir = test_temp_dir();
    let fake = dir.join("fakeherdr");
    std::fs::write(&fake, "#!/bin/sh\ni=0\nwhile [ $i -lt 150 ]; do printf '\\342\\202'; i=$((i+1)); done\n")
        .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let _bin = EnvGuard::set("HERDR_BIN_PATH", &fake.display().to_string());
    let err = herdr_call::<serde_json::Value>(&["workspace", "list"]).expect_err("an error");
    let want = format!("Unexpected herdr response: {}", "\u{FFFD}".repeat(200));
    assert_eq!(format!("Herdr: {err}"), format!("Herdr: {want}"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// write_default's and the folder chooser's output is Go's CombinedOutput: stdout and stderr in
/// the order the command wrote them, and exec's error text for a command not in $PATH.
#[test]
fn prj_combined_output_keeps_the_write_order() {
    let (out, err) = prj_combined_output("sh", &["-c", "echo warn >&2; echo path; exit 3"]);
    assert_eq!(String::from_utf8_lossy(&out), "warn\npath\n");
    assert_eq!(err.map(|e| e.to_string()).as_deref(), Some("exit status 3"));

    let (out, err) = prj_combined_output("nonexistent-xyz-cmd", &[]);
    assert!(out.is_empty());
    assert_eq!(
        err.map(|e| e.to_string()).as_deref(),
        Some("exec: \"nonexistent-xyz-cmd\": executable file not found in $PATH")
    );
    let err = prj_run("nonexistent-xyz-cmd", &[]).expect_err("an error");
    assert_eq!(err.to_string(), "exec: \"nonexistent-xyz-cmd\": executable file not found in $PATH");
}

/// os.Getenv keeps a value's bytes: a tab id or JACA_HERDR_OWN_TAB that is not UTF-8 still
/// names the tab.
#[test]
fn name_own_tab_reads_raw_env_bytes() {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    let dir = test_temp_dir();
    let log = dir.join("calls");
    let herdr = dir.join("herdr");
    let script =
        format!("#!/bin/sh\nprintf '%s ' \"$@\" >> '{}'\necho >> '{}'\n", log.display(), log.display());
    std::fs::write(&herdr, script).unwrap();
    std::fs::set_permissions(&herdr, std::fs::Permissions::from_mode(0o755)).unwrap();
    let _bin = EnvGuard::set("HERDR_BIN_PATH", herdr.to_str().unwrap());
    let _tab = EnvGuard::unset("HERDR_TAB_ID");
    let _own = EnvGuard::unset(OWN_TAB_ENV);
    // SAFETY: tests run one at a time, and the guards above restore the variables.
    unsafe {
        std::env::set_var("HERDR_TAB_ID", std::ffi::OsStr::from_bytes(b"t\xff1"));
        std::env::set_var(OWN_TAB_ENV, std::ffi::OsStr::from_bytes(b"\xff"));
    }
    name_own_tab("Projects - Jaca");
    let got = std::fs::read(&log).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(got, b"tab rename t\xff1 Projects - Jaca \ntab focus t\xff1 \n".to_vec());
}

/// A reply that repeats "result" decodes as Go's `struct{ Result any }` with Result set to the
/// caller's value: objects before the first null fill it (and merge), the null and anything after
/// it leave it as it was.
#[test]
fn herdr_call_repeated_result() {
    let target = HerdrTarget {
        project_root: "/r/p".to_string(),
        project_name: "p".to_string(),
        folder: "/r/p".to_string(),
        ..Default::default()
    };
    let list = r#"{"workspaces":[{"workspace_id":"w","label":"p"}]}"#;
    let cases = [
        (format!(r#"{{"result":{list},"result":null}}"#), true),
        (format!(r#"{{"result":null,"result":{list}}}"#), false),
        (format!(r#"{{"result":{list},"result":{{"other":1}}}}"#), true),
        (format!(r#"{{"result":{list},"result":null,"result":"x"}}"#), true),
        (r#"{"result":{"workspaces":[]},"result":{"workspaces":null}}"#.to_string(), false),
    ];
    for (stdout, launched) in cases {
        let ok = herdr_replies("");
        let reply = stdout.clone();
        let got = launch_with(
            &target,
            Arc::new(move |args: &[&str]| {
                if args.first() == Some(&"workspace") && args.get(1) == Some(&"list") {
                    return Ok(HerdrResult { stdout: reply.clone(), ..Default::default() });
                }
                ok(args)
            }),
        );
        let err = got.err.as_ref().map(|e| e.to_string());
        if launched {
            assert_eq!(err, None, "{stdout}");
            assert_eq!((got.workspace.as_str(), got.tab.as_str()), ("p", "p"), "{stdout}");
        } else {
            assert_eq!(err, Some(format!("Unexpected herdr response: {stdout}")), "{stdout}");
        }
    }
}
