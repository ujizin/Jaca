//! Port of overrides_test.go.
//!
//! These port the Swift tests that freeze the override logic: OverrideMatchingTests,
//! OverrideCompilerTests, OverrideClampTests, RoutedHostsSyncTests, OverrideRowGateTests and the
//! seeding cases of OverrideAuthoringTests.

use std::collections::HashMap;

use super::*;
use crate::*;

fn ov_rule(pattern: &str, change: impl FnOnce(&mut OverrideRule)) -> OverrideRule {
    let mut r = new_override_rule();
    r.matcher.pattern = pattern.to_string();
    r.routed_hosts = crate::derived_routed_hosts(&r.matcher);
    change(&mut r);
    r
}

fn strs(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

/// glob_matching is OverrideMatchingTests' table: the matcher semantics the editor's hint text
/// promises.
#[test]
fn glob_matching() {
    let cases: &[(&str, &str, &str, bool)] = &[
        ("anchored: a longer URL", "https://a.com/v1", "https://a.com/v1/users", false),
        ("anchored: the same URL", "https://a.com/v1", "https://a.com/v1", true),
        ("anchored: globstar tail", "https://a.com/v1/**", "https://a.com/v1/users", true),
        ("star is one segment", "https://a.com/v1/*/state", "https://a.com/v1/abc/state", true),
        ("star doesn't cross a slash", "https://a.com/v1/*/state", "https://a.com/v1/abc/def/state", false),
        ("globstar crosses slashes", "https://a.com/**/state", "https://a.com/v1/abc/def/state", true),
        ("globstar tail, deep", "https://a.com/**", "https://a.com/a/b/c/d", true),
        ("star falls back to an earlier globstar", "**/api/*", "https://x.com/api/v2/api/thing", true),
        ("star falls back, literal after", "https://a.com/**/v1/*x", "https://a.com/z/v1/q/v1/abx", true),
        ("backtracking keeps star within a segment", "https://a.com/*", "https://a.com/one/two", false),
        ("backtracking finds no match", "https://a.com/**/v1/*x", "https://a.com/z/v1/q/ab/x", false),
        ("globstar matches empty", "https://a.com/v1**", "https://a.com/v1", true),
        ("omitted scheme matches https", "a.com/v1", "https://a.com/v1", true),
        ("omitted scheme matches http", "a.com/v1", "http://a.com/v1", true),
        ("explicit scheme matches", "https://a.com/v1", "https://a.com/v1", true),
        ("explicit scheme is required", "https://a.com/v1", "http://a.com/v1", false),
        ("host ignores case", "https://API.example.com/v1", "https://api.EXAMPLE.com/v1", true),
        ("path keeps case", "https://a.com/Users", "https://a.com/users", false),
        ("port ignored when the pattern names none", "https://a.com/v1", "https://a.com:8443/v1", true),
        ("port matches", "https://a.com:8443/v1", "https://a.com:8443/v1", true),
        ("port differs", "https://a.com:9999/v1", "https://a.com:8443/v1", false),
        ("query ignored without a question mark", "https://a.com/v1", "https://a.com/v1?locale=en&x=1", true),
        (
            "query requirement, extra parameter",
            "https://a.com/v1?locale=en",
            "https://a.com/v1?locale=en&extra=1",
            true,
        ),
        (
            "query requirement, any order",
            "https://a.com/v1?locale=en",
            "https://a.com/v1?extra=1&locale=en",
            true,
        ),
        ("query requirement, other value", "https://a.com/v1?locale=en", "https://a.com/v1?locale=fr", false),
        ("query requirement, missing", "https://a.com/v1?locale=en", "https://a.com/v1", false),
        ("query value wildcard", "https://a.com/v1?token=*", "https://a.com/v1?token=abc123", true),
        (
            "query value partial wildcard",
            "https://a.com/v1?token=abc*",
            "https://a.com/v1?token=abc123",
            true,
        ),
        (
            "query value partial wildcard, no match",
            "https://a.com/v1?token=x*",
            "https://a.com/v1?token=abc123",
            false,
        ),
        ("fragment is never matched", "https://a.com/v1", "https://a.com/v1#section", true),
        ("encoded pattern, encoded URL", "https://a.com/a%20b", "https://a.com/a%20b", true),
        ("decoded pattern, encoded URL", "https://a.com/a b", "https://a.com/a%20b", true),
        ("companion metadata row", "**", "api.example.com:443", false),
    ];
    for &(name, pattern, url, want) in cases {
        let got = rule_matches(&ov_rule(pattern, |_| {}), url, "GET");
        assert_eq!(got, want, "{name}: {} vs {} = {got}, want {want}", go_quote(pattern), go_quote(url));
    }
}

/// glob_adversarial_pattern checks the failed-state memo: without it this pattern backtracks for
/// longer than a test may run.
#[test]
fn glob_adversarial_pattern() {
    let pattern = format!("https://a.com/{}b", "**a".repeat(12));
    let url = format!("https://a.com/{}", "a".repeat(300));
    let (tx, rx) = crossbeam_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = tx.send(rule_matches(&ov_rule(&pattern, |_| {}), &url, "GET"));
    });
    match rx.recv_timeout(std::time::Duration::from_secs(5)) {
        Ok(got) => assert!(!got, "matched a subject with no b"),
        Err(_) => panic!("the matcher didn't finish"),
    }
}

#[test]
fn url_facts() {
    let f = url_facts_of("https://API.Example.com/v1/Users?a=1&a=2&b=x").expect("a URL didn't parse");
    let want = UrlFacts {
        scheme: "https".into(),
        host: "api.example.com".into(),
        port: String::new(),
        path: "/v1/Users".into(),
        normalized: "https://api.example.com/v1/Users".into(),
        query: HashMap::from([("a".to_string(), strs(&["1", "2"])), ("b".to_string(), strs(&["x"]))]),
    };
    assert_eq!(f, want, "facts = {f:?}, want {want:?}");
    let f = url_facts_of("https://example.com").unwrap_or_default();
    assert_eq!(f.path, "/", "an empty path = {}, want /", go_quote(&f.path));
    let f = url_facts_of("http://a.com:8080/x%20y?q=a+b%26c").unwrap_or_default();
    assert!(
        f.port == "8080"
            && f.path == "/x y"
            && f.normalized == "http://a.com:8080/x y"
            && f.query.get("q") == Some(&strs(&["a+b&c"])),
        "port, decoded path and query = {f:?}"
    );
    let f = url_facts_of("https://[::1]:8080/x").unwrap_or_default();
    assert!(
        f.host == "[::1]" && f.port == "8080" && f.normalized == "https://[::1]:8080/x",
        "IPv6 host = {f:?}"
    );
    for not_http in ["api.example.com:443", "", "not a url", "ftp://a.com/x", "a.com/v1"] {
        assert!(url_facts_of(not_http).is_none(), "{} parsed as an HTTP URL", go_quote(not_http));
    }
}

#[test]
fn method_filter() {
    let cases: Vec<(&str, Vec<String>, &str, bool)> = vec![
        ("no methods is any method", vec![], "POST", true),
        ("a listed method", strs(&["GET"]), "GET", true),
        ("an unlisted method", strs(&["GET"]), "POST", false),
        ("the request's method in any case", strs(&["POST"]), "post", true),
    ];
    for (name, methods, method, want) in cases {
        let r = ov_rule("https://a.com/v1", |r| r.matcher.methods = methods);
        let got = rule_matches(&r, "https://a.com/v1", method);
        assert_eq!(got, want, "{name}: {got}, want {want}");
    }
}

#[test]
fn regex_matching() {
    let regex = |pattern: &str| ov_rule(pattern, |r| r.matcher.kind = "regex".into());
    let cases: &[(&str, &str, &str, bool)] = &[
        ("anchored to the whole URL", ".*/product-state", "https://a.com/v1/product-state", true),
        ("a partial pattern", "/product-state", "https://a.com/v1/product-state", false),
        ("case-insensitive", "HTTPS://A\\.COM/V1", "https://a.com/v1", true),
        ("the query is not matched", "https://a\\.com/v1", "https://a.com/v1?x=1", true),
        ("already anchored", "^https://a\\.com/.*$", "https://a.com/v1", true),
    ];
    for &(name, pattern, url, want) in cases {
        let got = rule_matches(&regex(pattern), url, "GET");
        assert_eq!(got, want, "{name}: {} vs {} = {got}, want {want}", go_quote(pattern), go_quote(url));
    }

    let invalid = regex("([");
    let set = compile_rules(std::slice::from_ref(&invalid), true);
    assert!(
        set.rules.is_empty() && set.diagnostic(&invalid.id) == "This regular expression isn't valid.",
        "an invalid regex compiled: {} rules, diagnostic {}",
        set.rules.len(),
        go_quote(&set.diagnostic(&invalid.id))
    );
    assert!(!rule_matches(&invalid, "https://a.com/v1", "GET"), "an invalid regex matched");
}

#[test]
fn pattern_error() {
    let m = |pattern: &str, kind: &str| RuleMatcher {
        pattern: pattern.into(),
        kind: kind.into(),
        methods: vec![],
    };
    // want "error" is any non-empty text.
    let cases = [
        ("an empty pattern is not an error", m("", "glob"), ""),
        ("an empty regex is not an error", m("", "regex"), ""),
        ("a glob", m("https://a.com/**", "glob"), ""),
        ("a blank glob", m("  ", "glob"), "This pattern isn't valid."),
        ("a regex", m(".*/users/\\d+", "regex"), ""),
        ("a broken regex", m("([", "regex"), "error"),
        ("a lookahead, which RE2 lacks", m("https://a.com/(?!v1).*", "regex"), "error"),
    ];
    for (name, matcher, want) in cases {
        let got = crate::pattern_error(&matcher);
        if want == "error" {
            assert!(!got.is_empty(), "{name}: no error");
        } else {
            assert_eq!(got, want, "{name}: {}, want {}", go_quote(&got), go_quote(want));
        }
    }
    // Go's error names the construct, so the user can tell why the app accepts it.
    let got = crate::pattern_error(&m("a(?=b)", "regex"));
    assert!(got.contains("(?="), "the lookahead error is {}", go_quote(&got));
    for (pattern, want) in [("a(?=b)", true), (r"(a)\1", true), ("a++", true), ("([", false), ("a.*", false)]
    {
        let got = regex_may_need_icu(pattern);
        assert_eq!(got, want, "regexMayNeedICU({}) = {got}, want {want}", go_quote(pattern));
    }
}

#[test]
fn derived_routed_hosts() {
    let m = |pattern: &str, kind: &str| RuleMatcher {
        pattern: pattern.into(),
        kind: kind.into(),
        methods: vec![],
    };
    let cases = [
        ("a literal host", m("https://api.example.com/lending/**", ""), strs(&["api.example.com"])),
        ("a literal host without a scheme", m("api.example.com/lending/**", ""), strs(&["api.example.com"])),
        (
            "a host with a port, in any case",
            m(" https://API.example.com:8443/x ", ""),
            strs(&["api.example.com"]),
        ),
        ("a wildcard for the whole host", m("**/product-state", ""), vec![]),
        ("a wildcard inside the host", m("*.example.com/v1/**", ""), vec![]),
        ("a regex never derives a host", m(".*", "regex"), vec![]),
        ("an empty pattern", RuleMatcher::default(), vec![]),
    ];
    for (name, matcher, want) in cases {
        let got = crate::derived_routed_hosts(&matcher);
        assert_eq!(got, want, "{name}: {got:?}, want {want:?}");
    }
    let host = literal_host("https://A.com/x");
    assert_eq!(host.as_deref(), Some("a.com"), "literalHost = {host:?}");
}

#[test]
fn generalize_pattern() {
    let cases = [
        (
            "a UUID segment",
            "https://a.com/v1/companies/3F2504E0-4F89-11D3-9A0C-0305E82C3301/state",
            "https://a.com/v1/companies/*/state",
        ),
        ("a numeric segment", "https://a.com/users/12345/posts", "https://a.com/users/*/posts"),
        ("a UUID without dashes", "https://a.com/x/3f2504e04f8911d39a0c0305e82c3301", "https://a.com/x/*"),
        ("a long token", "https://a.com/x/abc123def456ghi789/y", "https://a.com/x/*/y"),
        (
            "route segments stay",
            "https://a.com/lending/v1/product-state",
            "https://a.com/lending/v1/product-state",
        ),
        (
            "a long word with no digit stays",
            "https://a.com/x/internationalisation",
            "https://a.com/x/internationalisation",
        ),
        ("no path", "https://a.com", "https://a.com"),
        ("no scheme", "a.com/users/12345", "a.com/users/12345"),
        // Sidetic U+10940 is a letter from Unicode 17, the version Go's unicode package has.
        ("a Unicode 17 letter token", "https://x.com/𐥀𐥀𐥀𐥀𐥀𐥀𐥀𐥀𐥀𐥀𐥀𐥀𐥀𐥀𐥀1", "https://x.com/*"),
    ];
    for (name, input, want) in cases {
        let got = crate::generalize_pattern(input);
        assert_eq!(got, want, "{name}: {}, want {}", go_quote(&got), go_quote(want));
    }
}

/// compile_precedence_and_scope is OverrideCompilerTests' precedence and scope cases.
#[test]
fn compile_precedence_and_scope() {
    let named = |pattern: &str, name: &str| ov_rule(pattern, |r| r.name = name.into());
    let (broad, narrow) = (named("https://a.com/**", "broad"), named("https://a.com/v1/**", "narrow"));

    let set = compile_rules(&[broad.clone(), narrow.clone()], true);
    let r = set.first_match("https://a.com/v1/users", "GET", "", "");
    assert!(
        r.as_ref().is_some_and(|r| r.name == "broad"),
        "list order: first match = {:?}",
        r.map(|r| r.name)
    );
    let names: Vec<String> =
        set.all_matches("https://a.com/v1/x", "GET", "", "").into_iter().map(|r| r.name).collect();
    assert_eq!(names, strs(&["broad", "narrow"]), "all matches = {names:?}");
    let set = compile_rules(&[narrow.clone(), broad.clone()], true);
    let r = set.first_match("https://a.com/v1/x", "GET", "", "").unwrap_or_default();
    assert_eq!(r.name, "narrow", "reordered: first match = {}", go_quote(&r.name));

    let disabled = ov_rule("https://a.com/**", |r| r.enabled = false);
    assert!(
        compile_rules(std::slice::from_ref(&disabled), true).rules.is_empty(),
        "a disabled rule was compiled"
    );
    assert!(
        rule_matches(&disabled, "https://a.com/x", "GET"),
        "ruleMatches didn't compile a disabled rule as if enabled"
    );

    let scoped =
        compile_rules(&[ov_rule("https://a.com/**", |r| r.scope.app_ids = strs(&["com.example"]))], true);
    let scope_cases = [
        ("the scoped app", scoped.clone(), "", "com.example", true),
        ("another app", scoped.clone(), "", "com.other", false),
        ("an unknown app", scoped.clone(), "", "", false),
        (
            "an empty scope takes anything",
            compile_rules(std::slice::from_ref(&broad), true),
            "any",
            "any",
            true,
        ),
    ];
    for (name, set, device, app_id, want) in scope_cases {
        let got = set.first_match("https://a.com/x", "GET", device, app_id).is_some();
        assert_eq!(got, want, "{name}: matched = {got}, want {want}");
    }
    // The app asks matching_rule with no device or app, so a scoped rule isn't reported.
    assert!(scoped.matching_rule("https://a.com/x", "GET").is_none(), "matchingRule reported a scoped rule");
    // The master switch is the caller's to apply.
    assert!(
        compile_rules(std::slice::from_ref(&broad), false).matching_rule("https://a.com/x", "GET").is_some(),
        "matchingRule applied the master switch"
    );
}

/// routed_hosts is OverrideCompilerTests' blast-radius cases.
#[test]
fn routed_hosts() {
    let a = ov_rule("https://a.com/**", |_| {});
    let off = ov_rule("https://b.com/**", |r| r.enabled = false);
    let scoped = ov_rule("https://a.com/**", |r| r.scope.app_ids = strs(&["com.example"]));
    let wildcard = ov_rule("**/product-state", |_| {});
    let explicit = ov_rule("**/product-state", |r| r.routed_hosts = strs(&["api.example.com"]));
    let cases = [
        ("enabled rules only", vec![a.clone(), off.clone()], true, "", strs(&["a.com"])),
        ("master off routes nothing", vec![a.clone()], false, "", vec![]),
        ("in scope", vec![scoped.clone()], true, "com.example", strs(&["a.com"])),
        ("out of scope", vec![scoped.clone()], true, "com.other", vec![]),
        ("a wildcard host contributes nothing", vec![wildcard.clone()], true, "", vec![]),
        (
            "explicit hosts for a wildcard pattern",
            vec![explicit.clone()],
            true,
            "",
            strs(&["api.example.com"]),
        ),
        (
            "a host once, sorted",
            vec![explicit.clone(), a.clone(), a.clone()],
            true,
            "",
            strs(&["a.com", "api.example.com"]),
        ),
    ];
    for (name, rules, master, app_id, want) in cases {
        let got = compile_rules(&rules, master).routed_hosts("", app_id);
        assert_eq!(got, want, "{name}: {got:?}, want {want:?}");
    }
}

// filepath.Join cleans the blob path by its text before os.Stat: "../rules.json" is found while
// bodies/ is missing, and "x.bin/" is bodies/x.bin.
#[test]
fn body_diagnostic_cleans_the_blob_path() {
    let dir = test_temp_dir();
    let _e = EnvGuard::set("JACA_OVERRIDES_DIR", &dir.to_string_lossy());
    std::fs::write(dir.join("rules.json"), "[]").unwrap();
    let blob_rule = |name: &str| {
        ov_rule("https://a.com/**", |r| {
            r.action.respond.body =
                BodyRef { kind: "blob".into(), filename: name.into(), ..Default::default() }
        })
    };
    assert_eq!(body_diagnostic(&blob_rule("../rules.json")), "", "dotdot");
    std::fs::create_dir_all(dir.join("bodies")).unwrap();
    std::fs::write(dir.join("bodies").join("x.bin"), "x").unwrap();
    assert_eq!(body_diagnostic(&blob_rule("x.bin/")), "", "trailing slash");
    assert_eq!(body_diagnostic(&blob_rule("gone.bin")), "This override's saved body is missing.");

    // The bodies directory of a relative JACA_OVERRIDES_DIR is cleaned as Go's Join cleans it.
    let _rel = EnvGuard::set("JACA_OVERRIDES_DIR", "./x");
    assert_eq!(override_bodies_dir(), std::path::PathBuf::from("x/bodies"));
}

#[test]
fn compile_diagnostics() {
    let dir = test_temp_dir();
    let _e = EnvGuard::set("JACA_OVERRIDES_DIR", &dir.to_string_lossy());
    let (blob, err) = make_body_ref(&"x".repeat(INLINE_BODY_LIMIT as usize + 1));
    if let Some(err) = err {
        panic!("{err}");
    }
    let with_body = |body: BodyRef| ov_rule("https://a.com/**", |r| r.action.respond.body = body);
    let edit_with = |body: Option<BodyRef>| {
        ov_rule("https://a.com/**", |r| {
            r.action = RuleAction {
                kind: "editResponse".into(),
                edit: ResponseEdit { body, ..Default::default() },
                ..Default::default()
            }
        })
    };
    let file = |path: &str| BodyRef { kind: "file".into(), path: path.into(), ..Default::default() };
    let blob_named =
        |name: &str| BodyRef { kind: "blob".into(), filename: name.into(), ..Default::default() };
    let cases = [
        ("a rule with nothing wrong", ov_rule("https://a.com/**", |_| {}), true, ""),
        ("an empty pattern", ov_rule("", |_| {}), false, "This override has no URL pattern."),
        (
            "a missing body file",
            with_body(file("/nope/missing.json")),
            true,
            "Override file is missing: /nope/missing.json",
        ),
        ("a missing blob", with_body(blob_named("gone.bin")), true, "This override's saved body is missing."),
        ("a blob that is there", with_body(blob), true, ""),
        (
            "an inline body",
            with_body(BodyRef { kind: "inline".into(), text: "{}".into(), ..Default::default() }),
            true,
            "",
        ),
        ("an edit that keeps the origin's body", edit_with(None), true, ""),
        (
            "an edit with a missing body file",
            edit_with(Some(file("/nope/missing.json"))),
            true,
            "Override file is missing: /nope/missing.json",
        ),
        (
            "an empty pattern and a missing body",
            ov_rule("", |r| r.action.respond.body = blob_named("gone.bin")),
            false,
            "This override's saved body is missing.",
        ),
    ];
    for (name, rule, compiles, want) in cases {
        let set = compile_rules(std::slice::from_ref(&rule), true);
        let got = set.rules.len() == 1;
        assert_eq!(got, compiles, "{name}: compiled = {got}, want {compiles}");
        let got = set.diagnostic(&rule.id);
        assert_eq!(got, want, "{name}: diagnostic {}, want {}", go_quote(&got), go_quote(want));
    }
    let got = compile_rules(&[], true).diagnostic("no-such-rule");
    assert_eq!(got, "", "an unknown rule has the diagnostic {}", go_quote(&got));
}

/// clamp is OverrideClampTests: every action against the capability sets.
#[test]
fn clamp() {
    use std::time::Duration;
    let respond =
        RuleAction { kind: "respond".into(), respond: default_respond_spec(), ..Default::default() };
    let edit = RuleAction {
        kind: "editResponse".into(),
        edit: ResponseEdit { header_mode: "merge".into(), ..Default::default() },
        ..Default::default()
    };
    let map_remote =
        RuleAction { kind: "mapRemote".into(), map_remote: "https://b.com".into(), ..Default::default() };
    #[allow(clippy::type_complexity)]
    let cases: Vec<(&str, &RuleAction, i64, bool, bool, i64, &str, Duration, &str, i64, &str)> = vec![
        (
            "master off, no capabilities",
            &respond,
            0,
            false,
            true,
            0,
            "proceed",
            Duration::ZERO,
            "masterOff",
            0,
            "Overrides are paused.",
        ),
        (
            "master off, desktop terminated",
            &respond,
            CAP_DESKTOP_TERMINATED,
            false,
            true,
            0,
            "proceed",
            Duration::ZERO,
            "masterOff",
            0,
            "Overrides are paused.",
        ),
        (
            "a disabled rule",
            &respond,
            CAP_DESKTOP_TERMINATED,
            true,
            false,
            0,
            "proceed",
            Duration::ZERO,
            "noRuleMatched",
            0,
            "No override matched this request.",
        ),
        (
            "respond runs",
            &respond,
            CAP_DESKTOP_TERMINATED,
            true,
            true,
            0,
            "respond",
            Duration::ZERO,
            "",
            0,
            "",
        ),
        (
            "respond without short-circuit",
            &respond,
            0,
            true,
            true,
            0,
            "proceed",
            Duration::ZERO,
            "transportUnsupported",
            CAP_SHORT_CIRCUIT,
            "This rule can't run in HTTPS decryption capture.",
        ),
        ("edit runs", &edit, CAP_DESKTOP_TERMINATED, true, true, 0, "edit", Duration::ZERO, "", 0, ""),
        (
            "edit without bodies",
            &edit,
            CAP_EDIT_RESPONSE | CAP_SHORT_CIRCUIT | CAP_DELAY,
            true,
            true,
            0,
            "proceed",
            Duration::ZERO,
            "transportUnsupported",
            CAP_BODIES,
            "This rule needs response bodies, which HTTPS decryption capture doesn't provide.",
        ),
        (
            "mapRemote, no capabilities",
            &map_remote,
            0,
            true,
            true,
            0,
            "proceed",
            Duration::ZERO,
            "transportUnsupported",
            CAP_MAP_REMOTE,
            "Redirecting to another origin isn't supported by HTTPS decryption capture.",
        ),
        (
            "mapRemote, desktop terminated",
            &map_remote,
            CAP_DESKTOP_TERMINATED,
            true,
            true,
            0,
            "proceed",
            Duration::ZERO,
            "transportUnsupported",
            CAP_MAP_REMOTE,
            "Redirecting to another origin isn't supported by HTTPS decryption capture.",
        ),
        (
            "mapRemote, even when declared",
            &map_remote,
            CAP_DESKTOP_TERMINATED | CAP_MAP_REMOTE,
            true,
            true,
            0,
            "proceed",
            Duration::ZERO,
            "transportUnsupported",
            CAP_MAP_REMOTE,
            "Redirecting to another origin isn't supported by HTTPS decryption capture.",
        ),
        (
            "delay applied",
            &respond,
            CAP_DESKTOP_TERMINATED,
            true,
            true,
            250,
            "respond",
            Duration::from_millis(250),
            "",
            0,
            "",
        ),
        (
            "delay dropped when unsupported",
            &respond,
            CAP_SHORT_CIRCUIT,
            true,
            true,
            250,
            "respond",
            Duration::ZERO,
            "",
            0,
            "",
        ),
        (
            "negative delay is zero",
            &respond,
            CAP_DESKTOP_TERMINATED,
            true,
            true,
            -5,
            "respond",
            Duration::ZERO,
            "",
            0,
            "",
        ),
    ];
    for (
        name,
        action,
        caps,
        master,
        enabled,
        delay_millis,
        want_action,
        want_delay,
        want_kind,
        want_missing,
        want_message,
    ) in cases
    {
        let r = ov_rule("https://a.com/**", |r| {
            r.action = action.clone();
            r.enabled = enabled;
            r.delay_millis = delay_millis;
        });
        let (decision, skip) = decide_rule(Some(&r), TRANSPORT_MITM_PROXY, caps, master);
        assert!(
            decision.action == want_action && decision.delay == want_delay,
            "{name}: decided {decision:?}, want {want_action} after {want_delay:?}"
        );
        assert!(
            (decision.action != "proceed") == (decision.rule_id == r.id),
            "{name}: rule id {}",
            go_quote(&decision.rule_id)
        );
        assert!(
            skip.kind == want_kind && skip.missing == want_missing,
            "{name}: skip {skip:?}, want {want_kind} missing {want_missing}"
        );
        let got = skip_reason(&r, TRANSPORT_MITM_PROXY, caps, master);
        assert_eq!(got, want_message, "{name}: reason {}, want {}", go_quote(&got), go_quote(want_message));
    }

    let (decision, skip) = decide_rule(None, TRANSPORT_MITM_PROXY, CAP_DESKTOP_TERMINATED, true);
    assert!(
        decision.action == "proceed" && decision.delay == Duration::ZERO && skip.kind == "noRuleMatched",
        "no rule: {decision:?}, {skip:?}"
    );
}

#[test]
fn skip_messages() {
    let skip = |kind: &str, transport: Transport, missing: i64, detail: &str| InterceptSkip {
        kind: kind.into(),
        transport,
        missing,
        detail: detail.into(),
    };
    let cases = [
        (InterceptSkip::default(), ""),
        (skip("masterOff", Transport::default(), 0, ""), "Overrides are paused."),
        (
            skip("transportUnsupported", TRANSPORT_ANDROID_AGENT, CAP_BODIES, ""),
            "This rule needs response bodies, which in-process agent capture doesn't provide.",
        ),
        (
            skip("transportUnsupported", TRANSPORT_IOS_SIMULATOR_AGENT, CAP_BODIES, ""),
            "This rule needs response bodies, which iOS Simulator agent capture doesn't provide.",
        ),
        (
            skip("transportUnsupported", TRANSPORT_MITM_PROXY, CAP_MAP_REMOTE, ""),
            "Redirecting to another origin isn't supported by HTTPS decryption capture.",
        ),
        (
            skip("transportUnsupported", TRANSPORT_COMPANION_METADATA, CAP_SHORT_CIRCUIT, ""),
            "This rule can't run in companion flow metadata capture.",
        ),
        (skip("transportNotArmed", Transport::default(), 0, "adb reverse failed"), "adb reverse failed"),
        (skip("noRuleMatched", Transport::default(), 0, ""), "No override matched this request."),
    ];
    for (skip, want) in cases {
        let got = skip.message();
        assert_eq!(got, want, "{skip:?}: {}, want {}", go_quote(&got), go_quote(want));
    }
}

/// routed_hosts_sync is RoutedHostsSyncTests.
#[test]
fn routed_hosts_sync() {
    let api = strs(&["api.example.com"]);
    let sync = |hosts: Vec<String>, is_derived: bool| RoutedHostsSync { hosts, is_derived };
    let typed = sync(strs(&["a.example.com", "b.example.com"]), false);
    let cases = [
        (
            "a pattern that names a host derives it",
            RoutedHostsSync::default().after_matcher_change(&api),
            sync(api.clone(), true),
        ),
        (
            "derived hosts go when the pattern stops naming one",
            sync(api.clone(), true).after_matcher_change(&[]),
            RoutedHostsSync::default(),
        ),
        ("typed hosts survive a pattern that names none", typed.after_matcher_change(&[]), typed.clone()),
        ("a literal host replaces typed hosts", typed.after_matcher_change(&api), sync(api.clone(), true)),
        (
            "typing makes the set the user's",
            routed_hosts_after_user_edit(&strs(&["x.com"])),
            sync(strs(&["x.com"]), false),
        ),
        (
            "opening a rule recognises derived hosts",
            initial_routed_hosts(&api, &api),
            sync(api.clone(), true),
        ),
        ("opening a rule saved under a wildcard", initial_routed_hosts(&api, &[]), sync(api.clone(), false)),
        ("opening a rule with no hosts", initial_routed_hosts(&[], &[]), RoutedHostsSync::default()),
        (
            "opening a rule whose hosts are more than derived",
            initial_routed_hosts(&strs(&["api.example.com", "x.com"]), &api),
            sync(strs(&["api.example.com", "x.com"]), false),
        ),
    ];
    for (name, got, want) in cases {
        assert_eq!(got, want, "{name}: {got:?}, want {want:?}");
    }

    // Against the real matcher: switching to regex drops the glob's derived host.
    let mut matcher =
        RuleMatcher { pattern: "https://api.example.com/v1/*".into(), kind: "glob".into(), methods: vec![] };
    let glob = RoutedHostsSync::default().after_matcher_change(&crate::derived_routed_hosts(&matcher));
    assert_eq!(glob.hosts, api, "glob hosts = {:?}", glob.hosts);
    matcher.kind = "regex".into();
    let regex = glob.after_matcher_change(&crate::derived_routed_hosts(&matcher));
    assert!(regex.hosts.is_empty(), "regex hosts = {:?}", regex.hosts);
}

/// row_gate is OverrideRowGateTests.
#[test]
fn row_gate() {
    let active =
        ArmingState { state: "active".into(), port: 1, hosts: strs(&["a.com"]), ..Default::default() };
    let detached =
        ArmingState { state: "detached".into(), app_id: "com.example.App".into(), ..Default::default() };
    let waiting = ArmingState { state: "waitingForApp".into(), app_id: "a".into(), ..Default::default() };
    let idle = IDLE_ARMING.clone();
    const URL: &str = "https://a.com/v1/users";
    let cases = [
        (
            "iOS row with a stack that isn't okhttp3",
            TRANSPORT_IOS_SIMULATOR_AGENT,
            &active,
            true,
            true,
            URL,
            "urlsession",
            "",
        ),
        ("iOS row with no stack", TRANSPORT_IOS_SIMULATOR_AGENT, &active, true, true, URL, "", ""),
        (
            "iOS detached names the app",
            TRANSPORT_IOS_SIMULATOR_AGENT,
            &detached,
            true,
            true,
            URL,
            "",
            "com.example.App is running without the Jaca agent — relaunch it to resume.",
        ),
        ("Android row with an unknown stack", TRANSPORT_ANDROID_AGENT, &active, true, true, URL, "", ""),
        ("Android okhttp3 row", TRANSPORT_ANDROID_AGENT, &active, true, true, URL, "okhttp3", ""),
        (
            "Android row from another stack",
            TRANSPORT_ANDROID_AGENT,
            &active,
            true,
            true,
            URL,
            "urlconnection",
            "This request came from HttpURLConnection, not okhttp3 — Jaca can't divert it.",
        ),
        (
            "companion row",
            TRANSPORT_COMPANION_METADATA,
            &active,
            true,
            true,
            URL,
            "urlsession",
            "Overrides apply to in-process agent capture. Companion capture will follow.",
        ),
        ("proxy row, urlsession", TRANSPORT_MITM_PROXY, &active, true, true, URL, "urlsession", ""),
        ("proxy row, urlconnection", TRANSPORT_MITM_PROXY, &active, true, true, URL, "urlconnection", ""),
        (
            "overrides unavailable",
            TRANSPORT_MITM_PROXY,
            &active,
            true,
            false,
            URL,
            "",
            "Response overrides aren't available.",
        ),
        (
            "flow metadata row",
            TRANSPORT_COMPANION_METADATA,
            &active,
            true,
            true,
            "api.example.com:443",
            "",
            "This row is flow metadata, not an HTTP request.",
        ),
        (
            "stopped capture has no arming reason",
            TRANSPORT_IOS_SIMULATOR_AGENT,
            &detached,
            false,
            true,
            URL,
            "",
            "",
        ),
        (
            "stopped capture still blocks another stack",
            TRANSPORT_ANDROID_AGENT,
            &idle,
            false,
            true,
            URL,
            "urlconnection",
            "This request came from HttpURLConnection, not okhttp3 — Jaca can't divert it.",
        ),
        (
            "waiting for the app doesn't block authoring",
            TRANSPORT_IOS_SIMULATOR_AGENT,
            &waiting,
            true,
            true,
            URL,
            "",
            "",
        ),
    ];
    for (name, transport, arming, running, available, url, http_stack, want) in cases {
        let got = crate::row_gate(transport, arming, running, available, url, http_stack);
        assert_eq!(got, want, "{name}: {}, want {}", go_quote(&got), go_quote(want));
        if available {
            let txn = NetTransaction { url: url.into(), http_stack: http_stack.into(), ..Default::default() };
            let got = row_gate_reason(transport, &txn, running, arming);
            assert_eq!(got, want, "{name} (rowGateReason): {}, want {}", go_quote(&got), go_quote(want));
        }
    }
}

#[test]
fn transport_copy() {
    let (ios, android) = (transport_for("iosSimulator", "agent"), transport_for("android", "agent"));
    assert!(
        ios == TRANSPORT_IOS_SIMULATOR_AGENT
            && android == TRANSPORT_ANDROID_AGENT
            && transport_for("iosDevice", "") == TRANSPORT_MITM_PROXY,
        "transportFor: {}, {}, {}",
        go_quote(ios.0),
        go_quote(android.0),
        go_quote(transport_for("iosDevice", "").0)
    );
    // On the Simulator the Mac is the app's network: no origin caution, no tunnel to name.
    assert!(
        !(!ios.origin_explainer().is_empty()
            || ios.routing_scope_help().to_lowercase().contains("tunnel")
            || ios.routing_scope_help().to_lowercase().contains("adb")),
        "the Simulator copy names a tunnel or an origin caution"
    );
    let got = ios.port_label(41234);
    assert_eq!(got, "127.0.0.1:41234", "Simulator port label = {}", go_quote(&got));
    let got = android.port_label(41234);
    assert_eq!(got, "via adb reverse :41234", "Android port label = {}", go_quote(&got));
    assert!(
        android.routing_scope_help().contains("adb reverse") && !android.origin_explainer().is_empty(),
        "the Android copy doesn't name its tunnel or its origin caution"
    );
    assert!(
        !ios.capture_detail().contains("call stack") && ios.capture_detail().contains("URLSession"),
        "Simulator capture detail = {}",
        go_quote(&ios.capture_detail())
    );
    for tr in [
        TRANSPORT_ANDROID_AGENT,
        TRANSPORT_IOS_SIMULATOR_AGENT,
        TRANSPORT_MITM_PROXY,
        TRANSPORT_COMPANION_METADATA,
        Transport("newer"),
    ] {
        assert!(
            !(tr.label().is_empty()
                || tr.hosts_notice().is_empty()
                || tr.routing_scope_help().is_empty()
                || tr.capture_detail().is_empty()),
            "{} has an empty sentence",
            tr.0
        );
    }
    for (stack, want) in [
        ("okhttp3", "okhttp3"),
        ("okhttp2", "okhttp2"),
        ("urlconnection", "HttpURLConnection"),
        ("cronet", "cronet"),
    ] {
        let got = stack_label(stack);
        assert_eq!(
            got,
            want,
            "stackLabel({}) = {}, want {}",
            go_quote(stack),
            go_quote(&got),
            go_quote(want)
        );
    }
}

#[test]
fn blocked_message() {
    let a = |state: &str, app_id: &str, port: i64, message: &str| ArmingState {
        state: state.into(),
        app_id: app_id.into(),
        port,
        hosts: vec![],
        message: message.into(),
    };
    let cases = [
        (ArmingState::default(), ""),
        (IDLE_ARMING.clone(), ""),
        (a("active", "", 1, ""), ""),
        (a("waitingForAgent", "", 0, ""), "Arming — waiting for the agent to load in the app."),
        (a("agentTooOld", "", 0, ""), "This app has an older Jaca agent — rebuild it and restart capture."),
        (a("waitingForApp", "com.example.App", 0, ""), "Open com.example.App to resume capturing."),
        (
            a("detached", "com.example.App", 0, ""),
            "com.example.App is running without the Jaca agent — relaunch it to resume.",
        ),
        (a("failed", "", 0, "boom"), "boom"),
    ];
    for (state, want) in cases {
        let got = state.blocked_message();
        assert_eq!(got, want, "{state:?}: {}, want {}", go_quote(&got), go_quote(want));
    }
}

/// seeding is the seeding cases of OverrideAuthoringTests, plus OverrideSeeding's other
/// functions.
#[test]
fn seeding() {
    let dir = test_temp_dir();
    let _e = EnvGuard::set("JACA_OVERRIDES_DIR", &dir.to_string_lossy());
    let h = |name: &str, value: &str| HeaderPair { name: name.into(), value: value.into() };
    let txn = NetTransaction {
        method: "get".into(),
        url: "https://api.example.com/lending/v1/state?locale=en&x=1".into(),
        host: "api.example.com".into(),
        scheme: "https".into(),
        status_code: Some(201),
        response_content_type: "application/json; charset=utf-8".into(),
        response_headers: vec![
            h("Content-Type", "application/json"),
            h("Content-Length", "17"),
            h("content-encoding", "gzip"),
            h("Transfer-Encoding", "chunked"),
            h("Connection", "keep-alive"),
            h("X-Jaca-Override", "x"),
            h("ETag", "abc"),
        ],
        ..Default::default()
    };
    let (rule, err) = seed_rule(&txn, br#"{"b":1,"a":{"c":[1,2.50]}}"#);
    if let Some(err) = err {
        panic!("{err}");
    }
    assert!(
        rule.matcher.pattern == "https://api.example.com/lending/v1/state"
            && rule.matcher.kind == "glob"
            && rule.matcher.methods == strs(&["GET"]),
        "matcher = {:?}",
        rule.matcher
    );
    assert!(
        rule.name == "get state" && rule.enabled && is_uuid(&rule.id) && !rule.created_at.is_empty(),
        "rule = {rule:?}"
    );
    assert_eq!(rule.routed_hosts, strs(&["api.example.com"]), "routed hosts = {:?}", rule.routed_hosts);
    let want_body = "{\n  \"a\": {\n    \"c\": [\n      1,\n      2.50\n    ]\n  },\n  \"b\": 1\n}";
    let want = RespondSpec {
        status_code: 201,
        headers: vec![h("Content-Type", "application/json"), h("ETag", "abc")],
        body: BodyRef { kind: "inline".into(), text: want_body.into(), ..Default::default() },
    };
    assert!(rule.action.kind == "respond" && rule.action.respond == want, "action = {:?}", rule.action);

    // A rule seeded from a request matches that request, and the same path with another query.
    let set = compile_rules(std::slice::from_ref(&rule), true);
    for url in [txn.url.as_str(), "https://api.example.com/lending/v1/state?locale=fr&extra=9"] {
        assert!(set.first_match(url, "GET", "", "").is_some(), "the seeded rule doesn't match {url}");
    }

    let patterns = [
        ("query dropped", "https://a.com/v1/state?locale=en", "https://a.com/v1/state", "GET state"),
        ("no path", "https://a.com", "https://a.com/", "GET a.com"),
        ("port dropped", "http://a.com:8080/v1/", "http://a.com/v1/", "GET v1"),
        ("a flow-metadata row", "api.example.com:443", "api.example.com:443", "GET 443"),
        ("not a URL", "", "", "GET a.com"),
    ];
    for (name, url, want_pattern, want_name) in patterns {
        let txn = NetTransaction {
            method: "GET".into(),
            url: url.into(),
            host: "a.com".into(),
            ..Default::default()
        };
        let got = seed_pattern(&txn);
        assert_eq!(got, want_pattern, "{name}: pattern {}, want {}", go_quote(&got), go_quote(want_pattern));
        let got = seed_name(&txn);
        assert_eq!(got, want_name, "{name}: name {}, want {}", go_quote(&got), go_quote(want_name));
    }

    // No status yet, no headers worth keeping, no body.
    let (bare, err) = seed_rule(
        &NetTransaction {
            method: "POST".into(),
            url: "https://a.com/x".into(),
            response_headers: vec![h("Content-Length", "0")],
            ..Default::default()
        },
        &[],
    );
    assert!(
        err.is_none() && bare.action.respond == default_respond_spec(),
        "bare seed = {:?}, {:?}",
        bare.action.respond,
        err.map(|e| e.to_string())
    );

    // A body over the inline limit goes to the blob store, and reads back.
    let large = "y".repeat(INLINE_BODY_LIMIT as usize + 1);
    let (blobbed, err) = seed_rule(
        &NetTransaction {
            method: "GET".into(),
            url: "https://a.com/x".into(),
            response_content_type: "text/plain".into(),
            ..Default::default()
        },
        large.as_bytes(),
    );
    if let Some(err) = err {
        panic!("{err}");
    }
    let body = &blobbed.action.respond.body;
    assert_eq!(body.kind, "blob", "large body = {body:?}");
    let text = load_body_text(body);
    assert!(
        text.as_ref().is_ok_and(|text| *text == large),
        "the blob read back {} bytes, {:?}",
        text.as_ref().map_or(0, |t| t.len()),
        text.as_ref().err().map(|e| e.to_string())
    );
}

#[test]
fn seed_warning() {
    const STREAMED: &str = "This is a streamed response. Jaca can't capture streamed bodies, and an override replies with one complete body — the app's stream will end after your payload.";
    const TRUNCATED: &str = "The captured body hit the 1 MB cap and is truncated. Sending it as-is would return a truncated payload.";
    const BINARY: &str = "Binary responses are captured as text and can't be reproduced byte-for-byte.";
    let cases = [
        ("JSON", "application/json", 10, ""),
        ("no content type", "", 10, ""),
        ("server-sent events", "Text/Event-Stream", 10, STREAMED),
        ("gRPC", "application/grpc+proto", 10, STREAMED),
        ("at the capture cap", "application/json", 1024 * 1024, TRUNCATED),
        ("under the capture cap", "application/json", 1024 * 1024 - 1, ""),
        ("an image", "image/png", 10, BINARY),
        ("a form", "application/x-www-form-urlencoded", 10, ""),
        ("XML", "application/xml", 10, ""),
    ];
    for (name, content_type, body_len, want) in cases {
        let txn = NetTransaction { response_content_type: content_type.into(), ..Default::default() };
        let got = crate::seed_warning(&txn, &vec![0u8; body_len]);
        assert_eq!(got, want, "{name}: {}, want {}", go_quote(&got), go_quote(want));
    }
}

#[test]
fn blank_rule() {
    let blank = crate::blank_rule("");
    assert!(
        blank.matcher.pattern.is_empty()
            && blank.routed_hosts.is_empty()
            && blank.enabled
            && blank.display_name() == "Untitled override",
        "blank rule = {blank:?}"
    );
    let want = RuleAction { kind: "respond".into(), respond: default_respond_spec(), ..Default::default() };
    assert_eq!(blank.action, want, "blank action = {:?}", blank.action);
    let mut seeded = crate::blank_rule("API.example.com");
    assert!(
        seeded.matcher.pattern == "https://API.example.com/"
            && seeded.routed_hosts == strs(&["api.example.com"]),
        "seeded blank rule = {seeded:?}"
    );
    assert_eq!(
        seeded.display_name(),
        "https://API.example.com/",
        "display name = {}",
        go_quote(&seeded.display_name())
    );
    seeded.name = "Mine".into();
    assert_eq!(seeded.display_name(), "Mine", "display name = {}", go_quote(&seeded.display_name()));
    let (a, b) = (new_uuid(), new_uuid());
    assert!(
        a != b && is_uuid(&a) && a == a.to_uppercase() && a.as_bytes()[14] == b'4',
        "newUUID gave {} then {}",
        go_quote(&a),
        go_quote(&b)
    );
}

#[test]
fn body_store() {
    let dir = test_temp_dir();
    let dir_text = dir.to_string_lossy().to_string();
    let env = EnvGuard::set("JACA_OVERRIDES_DIR", &dir_text);
    assert_eq!(overrides_dir(), dir, "overridesDir = {:?}", overrides_dir());
    let at_limit = "é".repeat(INLINE_BODY_LIMIT as usize / 2);
    let over_limit = format!("{at_limit}x");
    let cases = [
        ("empty", String::new(), "none"),
        ("short", r#"{"ok":true}"#.to_string(), "inline"),
        ("at the limit, counted in bytes", at_limit.clone(), "inline"),
        ("over the limit", over_limit.clone(), "blob"),
    ];
    for (name, text, want_kind) in &cases {
        let (ref_, err) = make_body_ref(text);
        if err.is_some() || ref_.kind != *want_kind {
            panic!("{name}: {}, {:?}, want {want_kind}", ref_.kind, err.map(|e| e.to_string()));
        }
        let got = load_body_text(&ref_);
        assert!(
            got.as_ref().is_ok_and(|got| got == text),
            "{name}: read back {} bytes, {:?}",
            got.as_ref().map_or(0, |g| g.len()),
            got.as_ref().err().map(|e| e.to_string())
        );
        if ref_.kind == "blob" {
            assert!(
                ref_.filename.ends_with(".bin") && is_uuid(ref_.filename.trim_end_matches(".bin")),
                "{name}: blob named {}",
                go_quote(&ref_.filename)
            );
            let stat = std::fs::metadata(dir.join("bodies").join(&ref_.filename));
            assert!(stat.is_ok(), "{name}: {:?}", stat.err());
        }
    }

    let file = dir.join("body.json");
    let _ = std::fs::write(&file, "from a file");
    let _ = std::fs::write(dir.join("bodies").join("binary.bin"), [0xff, 0xfe]);
    let file_text = file.to_string_lossy().to_string();
    let missing = dir.join("nope").to_string_lossy().to_string();
    let r = |kind: &str, filename: &str, path: &str| BodyRef {
        kind: kind.into(),
        filename: filename.into(),
        path: path.into(),
        ..Default::default()
    };
    let reads = [
        ("the zero value", BodyRef::default(), "", false),
        ("a file", r("file", "", &file_text), "from a file", false),
        ("a missing file", r("file", "", &missing), "", true),
        ("a missing blob", r("blob", "nope.bin", ""), "", true),
        ("a blob name that leaves the store", r("blob", "../body.json", ""), "", true),
        ("a blob with no name", r("blob", "", ""), "", true),
        ("a blob that isn't text", r("blob", "binary.bin", ""), "", false),
    ];
    for (name, ref_, want, want_err) in reads {
        let got = load_body_text(&ref_);
        let (text, is_err) = match &got {
            Ok(text) => (text.clone(), false),
            Err(_) => (String::new(), true),
        };
        assert!(
            text == want && is_err == want_err,
            "{name}: {}, {:?}",
            go_quote(&text),
            got.err().map(|e| e.to_string())
        );
    }

    // A store that can't be written: the body stays inline, and the error says it wasn't spilled.
    drop(env);
    let _env = EnvGuard::set("JACA_OVERRIDES_DIR", &file.join("under-a-file").to_string_lossy());
    let (ref_, err) = make_body_ref(&over_limit);
    assert!(
        err.is_some() && ref_.kind == "inline" && ref_.text == over_limit,
        "unwritable store: {}, {:?}",
        ref_.kind,
        err.map(|e| e.to_string())
    );
    let mut binary = vec![0xffu8];
    binary.extend_from_slice(over_limit.as_bytes());
    let (ref_, err) = make_body_ref_bytes(&binary);
    assert!(
        err.is_some() && ref_.kind == "none",
        "unwritable store, binary body: {}, {:?}",
        ref_.kind,
        err.map(|e| e.to_string())
    );
}

/// body_blob_error_text checks that a blob that can't be written fails with Go's PathError text:
/// os.MkdirAll names the component that is not a directory, and os.WriteFile names the .tmp file.
#[test]
fn body_blob_error_text() {
    let over_limit = "x".repeat(INLINE_BODY_LIMIT as usize + 1);
    let root = test_temp_dir();
    let file = root.join("a-file");
    std::fs::write(&file, "x").unwrap();
    {
        let _env = EnvGuard::set("JACA_OVERRIDES_DIR", &file.join("x").to_string_lossy());
        let (_, err) = make_body_ref(&over_limit);
        let got = err.map(|e| e.to_string()).unwrap_or_default();
        assert_eq!(got, format!("mkdir {}: not a directory", file.display()));
    }
    {
        use std::os::unix::fs::PermissionsExt;
        let dir = root.join("store");
        let bodies = dir.join("bodies");
        std::fs::create_dir_all(&bodies).unwrap();
        std::fs::set_permissions(&bodies, std::fs::Permissions::from_mode(0o500)).unwrap();
        let _env = EnvGuard::set("JACA_OVERRIDES_DIR", &dir.to_string_lossy());
        let (_, err) = make_body_ref(&over_limit);
        let got = err.map(|e| e.to_string()).unwrap_or_default();
        std::fs::set_permissions(&bodies, std::fs::Permissions::from_mode(0o700)).unwrap();
        let prefix = format!("open {}/", bodies.display());
        assert!(
            got.starts_with(&prefix) && got.ends_with(".bin.tmp: permission denied"),
            "read-only bodies/: {}",
            go_quote(&got)
        );
    }
}

/// same_json compares two JSON texts by value, so key order and spacing don't matter. Numbers
/// compare as Go's float64 does (1 and 1.0 are equal). It panics (Go's t.Fatalf) when either
/// text doesn't parse.
pub fn same_json(got: impl AsRef<[u8]>, want: &str) -> bool {
    let a: serde_json::Value = match serde_json::from_slice(got.as_ref()) {
        Ok(a) => a,
        Err(err) => panic!("encoded JSON doesn't parse: {err}"),
    };
    let b: serde_json::Value = match serde_json::from_str(want) {
        Ok(b) => b,
        Err(err) => panic!("the fixture doesn't parse: {err}"),
    };
    same_json_value(&a, &b)
}

/// same_json_value is reflect.DeepEqual of two values json.Unmarshal decoded into `any`.
fn same_json_value(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    use serde_json::Value;
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same_json_value(x, y))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same_json_value(v, w)))
        }
        _ => a == b,
    }
}

const WIRE_RULE: &str = r#"{"action":{"kind":"respond","respond":{"body":{"kind":"inline","text":"{\"teapot\":true}"},"headers":[{"name":"Content-Type","value":"application/json"}],"statusCode":418}},"createdAt":"2026-10-06T11:58:00.000Z","delayMillis":250,"divertHosts":["api.example.com"],"enabled":true,"id":"3D5E8A10-7B2C-4F6D-9E1A-2B3C4D5E6F70","matcher":{"kind":"glob","methods":["GET"],"pattern":"https://api.example.com/users/*"},"name":"Stub users","scope":{"appIDs":[],"deviceIDs":[]}}"#;

const WIRE_EDIT_RULE: &str = r#"{"action":{"editResponse":{"body":{"kind":"file","path":"/tmp/users.json","watch":false},"headerMode":"replace","headers":[{"name":"X-Debug","value":"1"}],"removeHeaders":["Set-Cookie","ETag"],"statusCode":503},"kind":"editResponse"},"createdAt":"2026-10-06T11:58:00.000Z","delayMillis":0,"divertHosts":["b.example.com","a.example.com"],"enabled":false,"id":"0A1B2C3D-0000-4000-8000-00000000000A","matcher":{"kind":"regex","methods":["POST","GET"],"pattern":".*/users/\\d+"},"name":"","scope":{"appIDs":["com.example.app"],"deviceIDs":["emulator-5554"]}}"#;

const WIRE_EDIT_KEEP_RULE: &str = r#"{"action":{"editResponse":{"headerMode":"merge","headers":[],"removeHeaders":["Cache-Control"]},"kind":"editResponse"},"createdAt":"2026-10-06T11:58:00Z","delayMillis":0,"divertHosts":[],"enabled":true,"id":"0A1B2C3D-0000-4000-8000-00000000000B","matcher":{"kind":"glob","methods":[],"pattern":"a.com/**"},"name":"Keep","scope":{"appIDs":[],"deviceIDs":[]}}"#;

const WIRE_FILE_RULE: &str = r#"{"action":{"kind":"respond","respond":{"body":{"kind":"file","path":"/Users/me/mock.json","watch":true},"headers":[],"statusCode":200}},"createdAt":"2026-10-06T11:58:00.000Z","delayMillis":0,"divertHosts":["a.com"],"enabled":true,"id":"0A1B2C3D-0000-4000-8000-00000000000C","matcher":{"kind":"glob","methods":[],"pattern":"https://a.com/**"},"name":"Map local","scope":{"appIDs":[],"deviceIDs":[]}}"#;

const WIRE_BLOB_RULE: &str = r#"{"action":{"kind":"respond","respond":{"body":{"filename":"6F1C2B1E-9A0D-4C55-8E2B-0C1D2E3F4A5B.bin","kind":"blob"},"headers":[{"name":"Content-Type","value":"text/html"}],"statusCode":200}},"createdAt":"2026-10-06T11:58:00.000Z","delayMillis":0,"divertHosts":["a.com"],"enabled":true,"id":"0A1B2C3D-0000-4000-8000-00000000000D","matcher":{"kind":"glob","methods":[],"pattern":"https://a.com/**"},"name":"Big","scope":{"appIDs":[],"deviceIDs":[]}}"#;

const WIRE_MAP_REMOTE_RULE: &str = r#"{"action":{"kind":"mapRemote","mapRemote":"https://staging.example.com"},"createdAt":"2026-10-06T11:58:00.000Z","delayMillis":0,"divertHosts":["a.com"],"enabled":true,"id":"0A1B2C3D-0000-4000-8000-00000000000E","matcher":{"kind":"glob","methods":[],"pattern":"https://a.com/**"},"name":"Remote","scope":{"appIDs":[],"deviceIDs":[]}}"#;

const WIRE_STATE: &str = r#"{"armings":[{"state":{"hosts":["api.example.com"],"port":51234,"state":"active"},"target":{"deviceID":"emulator-5554","package":"com.example.app"}}],"hitCounts":{"3D5E8A10-7B2C-4F6D-9E1A-2B3C4D5E6F70":3},"lastActivity":"12:00:01 · applied Stub users","lastHitAt":{"3D5E8A10-7B2C-4F6D-9E1A-2B3C4D5E6F70":"2026-10-06T12:00:01.480Z"},"masterEnabled":true,"reclaimedTunnelCount":0,"rules":[]}"#;

const WIRE_TRANSACTION: &str = r#"{"bodiesEvicted":true,"callStack":["com.example.api.UserRepo.load(UserRepo.kt:42)"],"finishedAt":"2026-10-06T12:00:01.480Z","host":"api.example.com","httpStack":"okhttp3","id":"6F1C2B1E-9A0D-4C55-8E2B-0C1D2E3F4A5B","method":"GET","overriddenByRuleID":"3D5E8A10-7B2C-4F6D-9E1A-2B3C4D5E6F70","requestBytes":0,"requestHeaders":[{"name":"Accept","value":"application/json"}],"responseBytes":17,"responseContentType":"application/json","responseHeaders":[{"name":"Content-Type","value":"application/json"},{"name":"X-Jaca-Override","value":"3D5E8A10-7B2C-4F6D-9E1A-2B3C4D5E6F70"}],"responseReceivedAt":"2026-10-06T12:00:01.470Z","scheme":"https","startedAt":"2026-10-06T12:00:01.250Z","statusCode":418,"url":"https://api.example.com/users/42?expand=1"}"#;

const WIRE_CAPTURE_STATE: &str = r#"{"attachState":{"state":"idle"},"boundPort":0,"caReady":false,"hasRunningSource":true,"hasSelectedMode":true,"interceptCapabilities":15,"interceptWired":true,"isConnecting":false,"isRunning":true,"offeredSourceIDs":["agent"],"proxyNeedsSetup":false,"selectedSourceID":"agent","statusMessage":"agent: waiting for com.example.app to start…","targetPackage":"com.example.app"}"#;

fn h(name: &str, value: &str) -> HeaderPair {
    HeaderPair { name: name.into(), value: value.into() }
}

#[test]
fn rule_wire() {
    let rule: OverrideRule = unmarshal(WIRE_RULE).unwrap();
    let want = OverrideRule {
        id: "3D5E8A10-7B2C-4F6D-9E1A-2B3C4D5E6F70".into(),
        name: "Stub users".into(),
        enabled: true,
        matcher: RuleMatcher {
            pattern: "https://api.example.com/users/*".into(),
            kind: "glob".into(),
            methods: strs(&["GET"]),
        },
        scope: RuleScope { device_ids: vec![], app_ids: vec![] },
        action: RuleAction {
            kind: "respond".into(),
            respond: RespondSpec {
                status_code: 418,
                headers: vec![h("Content-Type", "application/json")],
                body: BodyRef {
                    kind: "inline".into(),
                    text: r#"{"teapot":true}"#.into(),
                    ..Default::default()
                },
            },
            ..Default::default()
        },
        delay_millis: 250,
        created_at: "2026-10-06T11:58:00.000Z".into(),
        routed_hosts: strs(&["api.example.com"]),
        group_id: String::new(),
    };
    assert_eq!(rule, want, "decoded {rule:?}\nwant    {want:?}");
    assert!(
        rule_matches(&rule, "https://api.example.com/users/42?expand=1", "GET"),
        "the decoded rule doesn't match its request"
    );

    // Nothing may be lost between overrides.state and overrides.save, including what the pane
    // doesn't show.
    let fixtures = [
        ("respond with an inline body", WIRE_RULE),
        ("edit with removeHeaders and scope", WIRE_EDIT_RULE),
        ("edit that keeps status and body", WIRE_EDIT_KEEP_RULE),
        ("respond with a file body", WIRE_FILE_RULE),
        ("respond with a blob body", WIRE_BLOB_RULE),
        ("mapRemote", WIRE_MAP_REMOTE_RULE),
    ];
    for (name, fixture) in fixtures {
        let rule: OverrideRule = match unmarshal(fixture) {
            Ok(rule) => rule,
            Err(err) => panic!("{name}: {err}"),
        };
        let encoded = marshal(&rule);
        assert!(
            encoded.as_ref().is_ok_and(|e| same_json(e, fixture)),
            "{name}: re-encoded as {:?}",
            encoded.map_err(|e| e.to_string())
        );
    }

    // The set order the daemon sent is kept, so a save doesn't reshuffle it.
    let edit: OverrideRule = unmarshal(WIRE_EDIT_RULE).unwrap_or_default();
    assert!(
        edit.routed_hosts == strs(&["b.example.com", "a.example.com"])
            && edit.action.edit.remove_headers == strs(&["Set-Cookie", "ETag"])
            && edit.action.edit.status_code == Some(503)
            && edit.action.edit.body
                == Some(BodyRef {
                    kind: "file".into(),
                    path: "/tmp/users.json".into(),
                    ..Default::default()
                }),
        "edit rule = {edit:?}"
    );
}

/// rule_decode_defaults is OverrideMigrationTests' contract: only the id is required.
#[test]
fn rule_decode_defaults() {
    const ID: &str = r#""id":"3d5e8a10-7b2c-4f6d-9e1a-2b3c4d5e6f70""#;
    let decode = |text: &str| -> OverrideRule {
        match unmarshal(text) {
            Ok(rule) => rule,
            Err(err) => panic!("{text}: {err}"),
        }
    };

    let bare = decode(&format!("{{{ID}}}"));
    assert!(
        bare.id == "3D5E8A10-7B2C-4F6D-9E1A-2B3C4D5E6F70"
            && bare.enabled
            && bare.name.is_empty()
            && bare.delay_millis == 0
            && bare.matcher.kind == "glob"
            && bare.matcher.pattern.is_empty()
            && bare.routed_hosts.is_empty()
            && !bare.created_at.is_empty(),
        "an id alone decoded as {bare:?}"
    );
    let want = RuleAction { kind: "respond".into(), respond: default_respond_spec(), ..Default::default() };
    assert_eq!(bare.action, want, "default action = {:?}", bare.action);
    let encoded = marshal(&bare);
    let want_json = format!(
        r#"{{"action":{{"kind":"respond","respond":{{"body":{{"kind":"none"}},"headers":[{{"name":"Content-Type","value":"application/json"}}],"statusCode":200}}}},"createdAt":"{}","delayMillis":0,"divertHosts":[],"enabled":true,"id":"3D5E8A10-7B2C-4F6D-9E1A-2B3C4D5E6F70","matcher":{{"kind":"glob","methods":[],"pattern":""}},"name":"","scope":{{"appIDs":[],"deviceIDs":[]}}}}"#,
        bare.created_at
    );
    assert!(
        encoded.as_ref().is_ok_and(|e| same_json(e, &want_json)),
        "an id alone encoded as {:?}",
        encoded.map_err(|e| e.to_string())
    );

    let respond =
        |spec: RespondSpec| RuleAction { kind: "respond".into(), respond: spec, ..Default::default() };
    let none = BodyRef { kind: "none".into(), ..Default::default() };
    let actions = [
        (
            "an unknown action kind is respond",
            r#"{"kind":"breakpoint","respond":{"statusCode":404}}"#,
            respond(RespondSpec {
                status_code: 404,
                headers: default_respond_spec().headers,
                body: none.clone(),
            }),
        ),
        ("no action kind is respond", "{}", respond(default_respond_spec())),
        (
            "an unknown body kind is none",
            r#"{"kind":"respond","respond":{"body":{"kind":"stream","text":"x"}}}"#,
            respond(default_respond_spec()),
        ),
        (
            "a blob with no filename is none",
            r#"{"kind":"respond","respond":{"body":{"kind":"blob"}}}"#,
            respond(default_respond_spec()),
        ),
        (
            "a file with no path is none",
            r#"{"kind":"respond","respond":{"body":{"kind":"file","watch":true}}}"#,
            respond(default_respond_spec()),
        ),
        (
            "a file is watched unless it says otherwise",
            r#"{"kind":"respond","respond":{"headers":[],"body":{"kind":"file","path":"/x"}}}"#,
            respond(RespondSpec {
                status_code: 200,
                headers: vec![],
                body: BodyRef { kind: "file".into(), path: "/x".into(), watch: true, ..Default::default() },
            }),
        ),
        (
            "an edit with nothing in it",
            r#"{"kind":"editResponse"}"#,
            RuleAction {
                kind: "editResponse".into(),
                edit: ResponseEdit { header_mode: "merge".into(), ..Default::default() },
                ..Default::default()
            },
        ),
        (
            "an edit with null fields",
            r#"{"kind":"editResponse","editResponse":{"statusCode":null,"body":null,"headers":null}}"#,
            RuleAction {
                kind: "editResponse".into(),
                edit: ResponseEdit { header_mode: "merge".into(), ..Default::default() },
                ..Default::default()
            },
        ),
        (
            "mapRemote with no URL",
            r#"{"kind":"mapRemote"}"#,
            RuleAction { kind: "mapRemote".into(), ..Default::default() },
        ),
        (
            "a header missing its value",
            r#"{"kind":"respond","respond":{"headers":[{"name":"X-A"}]}}"#,
            respond(RespondSpec { status_code: 200, headers: vec![h("X-A", "")], body: none.clone() }),
        ),
    ];
    for (name, action, want) in actions {
        let got = decode(&format!(r#"{{{ID},"action":{action}}}"#)).action;
        assert_eq!(got, want, "{name}: {got:?}, want {want:?}");
    }

    // A numeric createdAt is seconds since 1970, the daemon's other accepted form.
    let got = decode(&format!(r#"{{{ID},"createdAt":1791287880.5}}"#)).created_at;
    assert_eq!(got, "2026-10-06T11:58:00.500Z", "numeric createdAt = {}", go_quote(&got));
    let got = decode(&format!(r#"{{{ID},"enabled":false,"name":null,"unknownFutureKey":{{"a":1}}}}"#));
    assert!(!got.enabled && got.name.is_empty(), "explicit false and null: {got:?}");

    // What the app's decoder refuses, this refuses, so the pane lists the rules the app lists.
    let refused = [
        ("no id", r#"{"name":"x"}"#.to_string()),
        ("an id that is no UUID", r#"{"id":"abc"}"#.to_string()),
        ("an unknown matcher", format!(r#"{{{ID},"matcher":{{"kind":"xpath"}}}}"#)),
        (
            "an unknown header mode",
            format!(
                r#"{{{ID},"action":{{"kind":"editResponse","editResponse":{{"headerMode":"append"}}}}}}"#
            ),
        ),
        ("a name that is no text", format!(r#"{{{ID},"name":7}}"#)),
    ];
    for (name, text) in refused {
        assert!(unmarshal::<OverrideRule>(&text).is_err(), "{name} decoded");
    }
}

#[test]
fn overrides_state_wire() {
    let state: OverridesState = unmarshal(WIRE_STATE).unwrap();
    const ID: &str = "3D5E8A10-7B2C-4F6D-9E1A-2B3C4D5E6F70";
    let active = ArmingState {
        state: "active".into(),
        port: 51234,
        hosts: strs(&["api.example.com"]),
        ..Default::default()
    };
    assert!(
        state.master_enabled
            && state.rules.is_empty()
            && state.hit_counts.get(ID) == Some(&3)
            && state.last_hit_at.get(ID).map(String::as_str) == Some("2026-10-06T12:00:01.480Z")
            && state.last_activity == "12:00:01 · applied Stub users"
            && state.reclaimed_tunnel_count == 0,
        "state = {state:?}"
    );
    let got = state.arming("emulator-5554", "com.example.app");
    assert_eq!(got, active, "arming = {got:?}");
    // Keyed by device and app: the same app on another device has nothing armed.
    let got = state.arming("emulator-5556", "com.example.app");
    assert_eq!(got, *IDLE_ARMING, "arming on another device = {got:?}");
    let got = active.normalized().blocked_message();
    assert_eq!(got, "", "active is blocked: {}", go_quote(&got));
    let encoded = marshal(&state);
    assert!(
        encoded.as_ref().is_ok_and(|e| same_json(e, WIRE_STATE)),
        "re-encoded as {:?}",
        encoded.map_err(|e| e.to_string())
    );

    // One rule that doesn't decode is skipped; the others and the rest of the state stay.
    let tolerant = format!(
        r#"{{"rules":[{WIRE_RULE},{{"name":"no id"}},{WIRE_MAP_REMOTE_RULE}],"hitCounts":"broken","armings":[{{"target":{{"deviceID":"d","package":"p"}}}},{{"target":{{"deviceID":"d","package":"p"}},"state":{{"state":"fromTheFuture"}}}}]}}"#
    );
    let state: OverridesState = unmarshal(&tolerant).unwrap();
    assert!(
        state.rules.len() == 2
            && state.rules[0].name == "Stub users"
            && state.rules[1].action.kind == "mapRemote",
        "rules = {:?}",
        state.rules
    );
    // Go also checks HitCounts != nil: a HashMap is never nil.
    assert!(
        state.master_enabled && state.hit_counts.is_empty() && state.last_activity.is_empty(),
        "defaults = {state:?}"
    );
    assert!(
        state.armings.len() == 1 && state.arming("d", "p") == *IDLE_ARMING,
        "armings = {:?}",
        state.armings
    );
}

#[test]
fn arming_state_wire() {
    let a = |state: &str, app_id: &str, port: i64, hosts: &[&str], message: &str| ArmingState {
        state: state.into(),
        app_id: app_id.into(),
        port,
        hosts: strs(hosts),
        message: message.into(),
    };
    let idle = IDLE_ARMING.clone();
    let cases = [
        ("idle", r#"{"state":"idle"}"#, idle.clone(), r#"{"state":"idle"}"#),
        ("no state", "{}", idle.clone(), r#"{"state":"idle"}"#),
        (
            "a state from a newer build",
            r#"{"state":"paused","appID":"a"}"#,
            idle.clone(),
            r#"{"state":"idle"}"#,
        ),
        ("not an object", r#""active""#, idle.clone(), r#"{"state":"idle"}"#),
        (
            "waiting for the agent",
            r#"{"state":"waitingForAgent"}"#,
            a("waitingForAgent", "", 0, &[], ""),
            r#"{"state":"waitingForAgent"}"#,
        ),
        (
            "agent too old",
            r#"{"state":"agentTooOld"}"#,
            a("agentTooOld", "", 0, &[], ""),
            r#"{"state":"agentTooOld"}"#,
        ),
        (
            "waiting for the app",
            r#"{"state":"waitingForApp","appID":"com.a"}"#,
            a("waitingForApp", "com.a", 0, &[], ""),
            r#"{"state":"waitingForApp","appID":"com.a"}"#,
        ),
        (
            "detached",
            r#"{"appID":"com.a","state":"detached"}"#,
            a("detached", "com.a", 0, &[], ""),
            r#"{"state":"detached","appID":"com.a"}"#,
        ),
        (
            "active, hosts sorted on the way out",
            r#"{"state":"active","port":5,"hosts":["b.com","a.com"]}"#,
            a("active", "", 5, &["b.com", "a.com"], ""),
            r#"{"state":"active","port":5,"hosts":["a.com","b.com"]}"#,
        ),
        (
            "active with nothing else",
            r#"{"state":"active"}"#,
            a("active", "", 0, &[], ""),
            r#"{"state":"active","port":0,"hosts":[]}"#,
        ),
        (
            "failed",
            r#"{"state":"failed","message":"adb reverse failed"}"#,
            a("failed", "", 0, &[], "adb reverse failed"),
            r#"{"state":"failed","message":"adb reverse failed"}"#,
        ),
    ];
    for (name, wire, want, want_encoded) in cases {
        let got = unmarshal::<ArmingState>(wire);
        assert!(
            got.as_ref().is_ok_and(|got| *got == want),
            "{name}: decoded {:?}, want {want:?}",
            got.as_ref().map_err(|e| e.to_string())
        );
        let got = got.unwrap_or_default();
        let encoded = marshal(&got);
        assert!(
            encoded.as_ref().is_ok_and(|e| same_json(e, want_encoded)),
            "{name}: encoded {:?}, want {want_encoded}",
            encoded.map_err(|e| e.to_string())
        );
    }
}

#[test]
fn transaction_wire() {
    use chrono::TimeDelta;
    let txn: NetTransaction = unmarshal(WIRE_TRANSACTION).unwrap();
    assert!(
        txn.id == "6F1C2B1E-9A0D-4C55-8E2B-0C1D2E3F4A5B"
            && txn.method == "GET"
            && txn.host == "api.example.com"
            && txn.scheme == "https"
            && txn.url == "https://api.example.com/users/42?expand=1"
            && txn.bodies_evicted
            && txn.http_stack == "okhttp3"
            && txn.overridden_by_rule_id == "3D5E8A10-7B2C-4F6D-9E1A-2B3C4D5E6F70"
            && txn.response_bytes == 17
            && txn.error.is_empty()
            && txn.response_content_type == "application/json"
            && txn.call_stack == strs(&["com.example.api.UserRepo.load(UserRepo.kt:42)"]),
        "transaction = {txn:?}"
    );
    let got = txn.status_text();
    assert_eq!(got, "418", "status text = {}", go_quote(&got));
    let got = txn.path();
    assert_eq!(got, "/users/42", "path = {}", go_quote(&got));
    let d = txn.duration();
    assert!(
        d == Some(TimeDelta::milliseconds(230)) && format_net_duration(d) == "230 ms",
        "duration = {d:?}"
    );
    let d = txn.ttfb();
    assert_eq!(d, Some(TimeDelta::milliseconds(220)), "ttfb = {d:?}");
    let got = txn.display_response_headers();
    assert_eq!(got, vec![h("Content-Type", "application/json")], "display response headers = {got:?}");
    let got = txn.display_request_headers();
    assert_eq!(got, vec![h("Accept", "application/json")], "display request headers = {got:?}");
    let got = txn.request_content_type();
    assert_eq!(got, "", "request content type = {}", go_quote(&got));
    let got = row_gate_reason(TRANSPORT_ANDROID_AGENT, &txn, true, &IDLE_ARMING);
    assert_eq!(got, "", "row gate = {}", go_quote(&got));

    // In flight: only what a request has when it starts.
    let in_flight = r#"{"host":"a.com","id":"6F1C2B1E-9A0D-4C55-8E2B-0C1D2E3F4A5B","method":"POST","requestBytes":2,"requestHeaders":[{"name":"content-TYPE","value":"text/plain"},{"name":"x-jaca-original-url","value":"https://a.com"}],"responseBytes":0,"scheme":"https","startedAt":"2026-10-06T12:00:01.250Z","url":"https://a.com"}"#;
    let mut started: NetTransaction = unmarshal(in_flight).unwrap();
    let got = started.status_text();
    assert_eq!(got, "…", "in-flight status text = {}", go_quote(&got));
    assert!(started.duration().is_none(), "an unfinished request has a duration");
    assert!(started.ttfb().is_none(), "an unanswered request has a time to first byte");
    let got = started.path();
    assert_eq!(got, "https://a.com", "path of a URL without one = {}", go_quote(&got));
    let got = started.request_content_type();
    assert_eq!(got, "text/plain", "request content type = {}", go_quote(&got));
    let got = started.display_request_headers();
    assert_eq!(got.len(), 1, "display request headers = {got:?}");
    started.error = "connection reset".into();
    let got = started.status_text();
    assert_eq!(got, "ERR", "failed status text = {}", go_quote(&got));
    let got =
        NetTransaction { url: "api.example.com:443".into(), scheme: "https".into(), ..Default::default() }
            .path();
    assert_eq!(got, "443", "path of a flow-metadata row = {}", go_quote(&got));
}

#[test]
fn capture_state_wire() {
    let state: NetState = unmarshal(WIRE_CAPTURE_STATE).unwrap();
    let want = NetState {
        is_running: true,
        status_message: "agent: waiting for com.example.app to start…".into(),
        selected_source_id: "agent".into(),
        has_selected_mode: true,
        target_package: "com.example.app".into(),
        attach_state: IDLE_ARMING.clone(),
        intercept_wired: true,
        intercept_capabilities: CAP_DESKTOP_TERMINATED,
        has_running_source: true,
        offered_source_ids: Some(strs(&["agent"])),
        ..Default::default()
    };
    assert_eq!(state, want, "state = {state:?}\nwant    {want:?}");
    // Missing keys are the defaults, and an attach state this client can't read is idle.
    let state = unmarshal::<NetState>(r#"{"attachState":{"state":"detached","appID":"com.a"}}"#);
    assert!(
        state.as_ref().is_ok_and(|s| s.attach_state
            == ArmingState { state: "detached".into(), app_id: "com.a".into(), ..Default::default() }
            && !s.is_running),
        "partial state = {:?}",
        state.map_err(|e| e.to_string())
    );
    let state = unmarshal::<NetState>(r#"{"attachState":7,"isRunning":true}"#);
    assert!(
        state.as_ref().is_ok_and(|s| s.attach_state == *IDLE_ARMING && s.is_running),
        "unreadable attach state = {:?}",
        state.map_err(|e| e.to_string())
    );
}

#[test]
fn net_formatting() {
    use chrono::TimeDelta;
    let sizes = [
        (0, "—"),
        (-1, "—"),
        (1, "1 B"),
        (1023, "1023 B"),
        (1024, "1.0 KB"),
        (1536, "1.5 KB"),
        (1024 * 1024 - 1, "1024.0 KB"),
        (1024 * 1024, "1.0 MB"),
        (5 * 1024 * 1024 / 2, "2.5 MB"),
    ];
    for (bytes, want) in sizes {
        let got = format_net_size(bytes);
        assert_eq!(got, want, "formatNetSize({bytes}) = {}, want {}", go_quote(&got), go_quote(want));
    }
    let durations = [
        (TimeDelta::zero(), false, "—"),
        (TimeDelta::zero(), true, "0 ms"),
        (TimeDelta::milliseconds(230), true, "230 ms"),
        (TimeDelta::microseconds(999900), true, "999 ms"),
        (TimeDelta::seconds(1), true, "1.00 s"),
        (TimeDelta::milliseconds(1234), true, "1.23 s"),
        (TimeDelta::seconds(75), true, "75.00 s"),
    ];
    for (d, ok, want) in durations {
        let got = format_net_duration(ok.then_some(d));
        assert_eq!(got, want, "formatNetDuration({d:?}, {ok}) = {}, want {}", go_quote(&got), go_quote(want));
    }
    let ff2048 = vec![0xffu8; 2048];
    let bodies: [(&str, &[u8], &str, &str); 10] = [
        ("empty", b"", "application/json", ""),
        (
            "JSON, keys sorted",
            br#"{"b":1,"a":[true,null,"x/y"]}"#,
            "application/JSON; charset=utf-8",
            "{\n  \"a\": [\n    true,\n    null,\n    \"x/y\"\n  ],\n  \"b\": 1\n}",
        ),
        (
            "JSON numbers keep their digits",
            b"[1.10,12345678901234567890]",
            "application/json",
            "[\n  1.10,\n  12345678901234567890\n]",
        ),
        ("JSON that doesn't parse", br#"{"a":"#, "application/json", r#"{"a":"#),
        ("JSON followed by more", br#"{"a":1} x"#, "application/json", r#"{"a":1} x"#),
        ("a top-level fragment is left alone", br#""text""#, "application/json", r#""text""#),
        ("JSON under another type", br#"{"b":1,"a":2}"#, "text/plain", r#"{"b":1,"a":2}"#),
        ("text", "héllo <b>".as_bytes(), "text/html", "héllo <b>"),
        ("binary", b"\xff\xfe\x00", "image/png", "<3 B binary data>"),
        ("binary under a JSON type", &ff2048, "application/json", "<2.0 KB binary data>"),
    ];
    for (name, body, content_type, want) in bodies {
        let got = net_body_text(body, content_type);
        assert_eq!(got, want, "{name}: {}, want {}", go_quote(&got), go_quote(want));
    }
}

const GROUP_A: &str = "A0000000-0000-4000-8000-00000000000A";
const GROUP_B: &str = "B0000000-0000-4000-8000-00000000000B";

/// A daemon with groups sends them in display order, and a rule names its group by groupID.
#[test]
fn overrides_state_groups_wire() {
    let grouped = WIRE_RULE.replacen(
        r#""enabled":true,"#,
        &format!(r#""enabled":true,"groupID":"{}","#, GROUP_A.to_lowercase()),
        1,
    );
    let text = format!(
        r#"{{"masterEnabled":true,"rules":[{grouped},{WIRE_MAP_REMOTE_RULE}],"groups":[{{"id":"{GROUP_A}","name":"Checkout","enabled":false,"createdAt":"2026-10-06T11:00:00.000Z"}},{{"id":"{GROUP_B}"}},{{"name":"no id"}},{{"id":"{GROUP_A}","name":"twice"}}]}}"#
    );
    let state: OverridesState = unmarshal(&text).unwrap();
    let want = vec![
        OverrideGroup {
            id: GROUP_A.into(),
            name: "Checkout".into(),
            enabled: false,
            created_at: "2026-10-06T11:00:00.000Z".into(),
            parent_id: String::new(),
        },
        OverrideGroup {
            id: GROUP_B.into(),
            name: String::new(),
            enabled: true,
            created_at: state.groups.get(1).map(|g| g.created_at.clone()).unwrap_or_default(),
            parent_id: String::new(),
        },
    ];
    assert!(
        state.has_groups && state.groups == want,
        "groups = {:?} (has {}), want {want:?}",
        state.groups,
        state.has_groups
    );
    assert!(
        state.rules.len() == 2 && state.rules[0].group_id == GROUP_A && state.rules[1].group_id.is_empty(),
        "rules = {:?}",
        state.rules
    );
    assert!(
        state.group_of(&state.rules[0]) == GROUP_A
            && state.group_rule_count(GROUP_A) == 1
            && state.group_rule_count(GROUP_B) == 0,
        "groupOf = {}, counts {} {}",
        go_quote(&state.group_of(&state.rules[0])),
        state.group_rule_count(GROUP_A),
        state.group_rule_count(GROUP_B)
    );
    let g = &state.groups[1];
    assert_eq!(
        g.display_name(),
        "Untitled group",
        "an unnamed group is called {}",
        go_quote(&g.display_name())
    );
    let encoded = marshal(&state).unwrap_or_default();
    let again = unmarshal::<OverridesState>(&encoded);
    assert!(
        again.as_ref().is_ok_and(|a| a.has_groups && a.groups == want),
        "re-decoded groups {:?} from {encoded} ({:?})",
        again.as_ref().map(|a| a.groups.clone()).unwrap_or_default(),
        again.as_ref().err().map(|e| e.to_string())
    );

    // A daemon from before groups: no groups key, and the state encodes without one.
    let old: OverridesState = unmarshal(WIRE_STATE).unwrap();
    assert!(!old.has_groups && old.groups.is_empty(), "an old state has groups: {:?}", old.groups);
    let encoded = marshal(&old).unwrap_or_default();
    assert!(!encoded.contains("groups"), "an old state encoded with groups: {encoded}");
    // An empty list is still a daemon that has groups.
    let none = unmarshal::<OverridesState>(r#"{"rules":[],"groups":[]}"#);
    assert!(none.as_ref().is_ok_and(|n| n.has_groups), "an empty groups list reads as no groups: {none:?}");
    let encoded = marshal(&none.unwrap_or_default()).unwrap_or_default();
    assert!(encoded.contains(r#""groups":[]"#), "an empty groups list encoded as {encoded}");
}

/// groupID goes back to the daemon as it came, so saving a rule from the editor keeps it in its
/// group; a rule in no group sends no groupID.
#[test]
fn rule_group_id_round_trip() {
    let grouped =
        WIRE_RULE.replacen(r#""enabled":true,"#, &format!(r#""enabled":true,"groupID":"{GROUP_A}","#), 1);
    let rule: OverrideRule = unmarshal(&grouped).unwrap();
    assert_eq!(rule.group_id, GROUP_A, "groupID = {}", go_quote(&rule.group_id));
    let encoded = marshal(&rule);
    assert!(
        encoded.as_ref().is_ok_and(|e| same_json(e, &grouped)),
        "re-encoded as {:?}",
        encoded.map_err(|e| e.to_string())
    );
    // Through the editor: open, save, and the group is still there.
    let mut v = test_net_viewer();
    v.open_editor(rule, false, "");
    let built = v.ovui.draft.as_ref().map(|d| d.build());
    assert!(
        matches!(&built, Some(Ok(b)) if b.group_id == GROUP_A),
        "the editor built groupID {:?}",
        built.map(|b| b.map(|b| b.group_id).map_err(|e| e.to_string()))
    );
    for (name, text) in [
        ("absent", WIRE_RULE.to_string()),
        ("null", WIRE_RULE.replacen(r#""enabled":true,"#, r#""enabled":true,"groupID":null,"#, 1)),
        ("no UUID", WIRE_RULE.replacen(r#""enabled":true,"#, r#""enabled":true,"groupID":"checkout","#, 1)),
    ] {
        let r = unmarshal::<OverrideRule>(&text);
        let Ok(r) = r else {
            panic!("{name}: {:?}", r.err().map(|e| e.to_string()));
        };
        assert!(r.group_id.is_empty(), "{name}: groupID {}", go_quote(&r.group_id));
        let encoded = marshal(&r).unwrap_or_default();
        assert!(!encoded.contains("groupID"), "{name}: encoded with a groupID: {encoded}");
    }
}

/// A rule applies only when the master switch, its own switch and its group's are all on. A
/// groupID naming no listed group is no group.
#[test]
fn rule_effective_enabled() {
    let in_ = |group: &str, enabled: bool| {
        ov_rule("https://a.com/**", |r| {
            r.group_id = group.into();
            r.enabled = enabled;
        })
    };
    let group = |id: &str, enabled: bool| OverrideGroup { id: id.into(), enabled, ..Default::default() };
    let mut state = OverridesState {
        master_enabled: true,
        has_groups: true,
        groups: vec![group(GROUP_A, true), group(GROUP_B, false)],
        ..Default::default()
    };
    let cases = [
        ("no group, on", in_("", true), true),
        ("no group, off", in_("", false), false),
        ("group on, rule on", in_(GROUP_A, true), true),
        ("group on, rule off", in_(GROUP_A, false), false),
        ("group off, rule on", in_(GROUP_B, true), false),
        ("unknown group, rule on", in_("C0000000-0000-4000-8000-00000000000C", true), true),
    ];
    for (name, rule, want) in cases {
        let got = state.rule_applies(&rule);
        assert_eq!(got, want, "{name}: applies = {got}, want {want}");
        let got = state.rule_on(&rule);
        assert_eq!(got, want, "{name}: on = {got}, want {want}");
    }
    state.master_enabled = false;
    assert!(
        !state.rule_applies(&in_("", true)) && state.rule_on(&in_("", true)),
        "the master switch: applies must be off, on must not look at it"
    );

    // A rule in a group that is off doesn't match a request.
    state.master_enabled = true;
    let off = in_(GROUP_B, true);
    state.rules = vec![off];
    let mut v = test_net_viewer();
    v.set_overrides(state.clone());
    assert!(v.rules.matching_rule("https://a.com/x", "GET").is_none(), "a rule in a disabled group matched");
    let (text, _) = v.overrides_badge();
    assert_eq!(text, "", "the Overrides button counts a rule in a disabled group: {}", go_quote(&text));
    state.groups[1].enabled = true;
    v.set_overrides(state);
    assert!(
        v.rules.matching_rule("https://a.com/x", "GET").is_some(),
        "a rule in an enabled group didn't match"
    );
}

/// A group's parentID reads as an uppercase UUID. A group from an old daemon has none, and a null
/// or a parentID that is no UUID is the top level. It goes back on save only when there is one.
#[test]
fn override_group_parent_wire() {
    let cases = [
        ("absent", format!(r#"{{"id":"{GROUP_B}","name":"Cards"}}"#), ""),
        ("null", format!(r#"{{"id":"{GROUP_B}","parentID":null}}"#), ""),
        ("no UUID", format!(r#"{{"id":"{GROUP_B}","parentID":"checkout"}}"#), ""),
        ("lowercase", format!(r#"{{"id":"{GROUP_B}","parentID":"{}"}}"#, GROUP_A.to_lowercase()), GROUP_A),
    ];
    for (name, text, want) in cases {
        let g = unmarshal::<OverrideGroup>(&text);
        let Ok(g) =
            g.as_ref().map(Clone::clone).map_err(|e| e.to_string()).and_then(|g| {
                if g.parent_id == want && g.id == GROUP_B { Ok(g) } else { Err(format!("{g:?}")) }
            })
        else {
            panic!("{name}: {g:?}, want parent {}", go_quote(want));
        };
        let encoded = marshal(&g).unwrap_or_default();
        let has = encoded.contains(r#""parentID""#);
        assert_eq!(has, !want.is_empty(), "{name}: encoded as {encoded}");
        let again = unmarshal::<OverrideGroup>(&encoded);
        assert!(
            again.as_ref().is_ok_and(|a| *a == g),
            "{name}: round trip {:?}, want {g:?}",
            again.map_err(|e| e.to_string())
        );
    }
}

/// The transport follows the capture's source: the proxy for the device proxy and Chrome, flow
/// metadata for the companion app, and the platform's agent for the agent or no source yet.
#[test]
fn transport_for_source() {
    let cases = [
        ("android", "agent", TRANSPORT_ANDROID_AGENT),
        ("iosSimulator", "agent", TRANSPORT_IOS_SIMULATOR_AGENT),
        ("android", "mitm", TRANSPORT_MITM_PROXY),
        ("iosSimulator", "mitm", TRANSPORT_MITM_PROXY),
        ("mac", "browser", TRANSPORT_MITM_PROXY),
        ("android", "companion", TRANSPORT_COMPANION_METADATA),
        ("android", "", TRANSPORT_ANDROID_AGENT),
        ("iosSimulator", "", TRANSPORT_IOS_SIMULATOR_AGENT),
        ("iosDevice", "", TRANSPORT_MITM_PROXY),
        ("mac", "", TRANSPORT_MITM_PROXY),
    ];
    for (platform, source, want) in cases {
        let got = transport_for(platform, source);
        assert_eq!(
            got,
            want,
            "transportFor({}, {}) = {}, want {}",
            go_quote(platform),
            go_quote(source),
            go_quote(got.0),
            go_quote(want.0)
        );
    }
}

// Group ids for the tree tests.
const GROUP_C: &str = "C0000000-0000-4000-8000-0000000000C1";
const GROUP_D: &str = "D0000000-0000-4000-8000-0000000000D1";
const GROUP_E: &str = "E0000000-0000-4000-8000-0000000000E1";
const GROUP_F: &str = "F0000000-0000-4000-8000-0000000000F1";
const GROUP_G: &str = "A0000000-0000-4000-8000-0000000000A2";
const NO_SUCH: &str = "A0000000-0000-4000-8000-0000000000A3";

/// tree_state is A > B > C, D whose parent is not listed, E and F that name each other as
/// parent, G in E, and H that names itself.
fn tree_state() -> OverridesState {
    let g = |id: &str, name: &str, parent: &str| OverrideGroup {
        id: id.into(),
        name: name.into(),
        enabled: true,
        created_at: String::new(),
        parent_id: parent.into(),
    };
    OverridesState {
        master_enabled: true,
        has_groups: true,
        groups: vec![
            g(GROUP_A, "Checkout", ""),
            g(GROUP_B, "Cards", GROUP_A),
            g(GROUP_C, "Visa", GROUP_B),
            g(GROUP_D, "Lost", NO_SUCH),
            g(GROUP_E, "Loop 1", GROUP_F),
            g(GROUP_F, "Loop 2", GROUP_E),
            g(GROUP_G, "In loop", GROUP_E),
            g("A0000000-0000-4000-8000-0000000000A4", "Self", "A0000000-0000-4000-8000-0000000000A4"),
        ],
        ..Default::default()
    }
}

fn group_names(gs: &[OverrideGroup]) -> String {
    gs.iter().map(|g| g.display_name()).collect::<Vec<_>>().join(",")
}

/// The tree helpers: an unknown parent and a cycle read as the top level, and no walk loops.
#[test]
fn override_group_tree() {
    let s = tree_state();
    let got = group_names(&s.child_groups(""));
    assert_eq!(got, "Checkout,Lost,Loop 1,Loop 2,Self", "top level = {got}");
    let got = group_names(&s.child_groups(GROUP_A));
    assert_eq!(got, "Cards", "in Checkout = {got}");
    let got = group_names(&s.child_groups(GROUP_E));
    assert_eq!(got, "In loop", "in Loop 1 = {got}");
    for (id, want) in [
        (GROUP_C, "Checkout / Cards / Visa"),
        (GROUP_A, "Checkout"),
        (GROUP_D, "Lost"),
        (GROUP_F, "Loop 2"),
        (GROUP_G, "Loop 1 / In loop"),
        (NO_SUCH, ""),
    ] {
        let got = s.group_path(id);
        assert_eq!(got, want, "path of {id} = {}, want {}", go_quote(&got), go_quote(want));
    }
    let got = s.descendants(GROUP_A);
    assert_eq!(
        got,
        HashMap::from([(GROUP_B.to_string(), true), (GROUP_C.to_string(), true)]),
        "descendants of Checkout = {got:?}"
    );
    let got = s.descendants(GROUP_E);
    assert_eq!(got, HashMap::from([(GROUP_G.to_string(), true)]), "descendants of Loop 1 = {got:?}");
    let got = s.descendants(GROUP_C);
    assert!(got.is_empty(), "descendants of Visa = {got:?}");
    let got = s.group_chain(GROUP_C);
    assert_eq!(got, strs(&[GROUP_A, GROUP_B, GROUP_C]), "chain of Visa = {got:?}");
}

/// A rule is on only when it, its group and every group above it are on; a rule under a group
/// that is off doesn't match.
#[test]
fn rule_on_through_ancestors() {
    let mut s = tree_state();
    let in_ = |group: &str| ov_rule("https://a.com/**", |r| r.group_id = group.into());
    assert!(
        s.rule_on(&in_(GROUP_C)) && s.rule_on(&in_(GROUP_G)) && s.group_on(GROUP_C),
        "a rule under groups that are all on is off"
    );
    s.groups[0].enabled = false; // Checkout
    assert!(
        !(s.rule_on(&in_(GROUP_C))
            || s.rule_on(&in_(GROUP_B))
            || s.group_on(GROUP_C)
            || s.rule_applies(&in_(GROUP_C))),
        "a rule under a group that is off is on"
    );
    assert!(s.rule_on(&in_(GROUP_D)) && s.rule_on(&in_("")), "a group outside Checkout went off with it");
    s.groups[0].enabled = true;
    s.groups[4].enabled = false; // Loop 1
    assert!(!s.rule_on(&in_(GROUP_G)) && s.rule_on(&in_(GROUP_F)), "a cycle broke the ancestor walk");

    let mut s = tree_state();
    s.groups[0].enabled = false;
    s.rules = vec![in_(GROUP_C)];
    let mut v = test_net_viewer();
    v.set_overrides(s.clone());
    assert!(
        v.rules.matching_rule("https://a.com/x", "GET").is_none(),
        "a rule under a disabled group matched"
    );
    s.groups[0].enabled = true;
    v.set_overrides(s);
    assert!(
        v.rules.matching_rule("https://a.com/x", "GET").is_some(),
        "a rule under enabled groups didn't match"
    );
}

/// The new state fields decode, and a jacad without them leaves the offered sources nil.
#[test]
fn capture_state_setup_wire() {
    let state: NetState = unmarshal(
        r#"{"boundPort":8899,"proxyNeedsSetup":true,"caReady":false,"offeredSourceIDs":["mitm"],"selectedSourceID":"mitm"}"#,
    )
    .unwrap();
    assert!(
        state.bound_port == 8899
            && state.proxy_needs_setup
            && !state.ca_ready
            && state.offered_source_ids == Some(strs(&["mitm"])),
        "state = {state:?}"
    );
    let state = unmarshal::<NetState>(r#"{"isRunning":false}"#);
    assert!(
        state.as_ref().is_ok_and(|s| s.offered_source_ids.is_none()),
        "old state = {:?}",
        state.map_err(|e| e.to_string())
    );
    let state = unmarshal::<NetState>(r#"{"offeredSourceIDs":[]}"#);
    assert!(
        state.as_ref().is_ok_and(|s| s.offered_source_ids == Some(vec![])),
        "no offered sources = {:?}",
        state.map(|s| s.offered_source_ids).map_err(|e| e.to_string())
    );
}

/// OverrideHostFilter parity: on a device's MITM proxy a rule with routed hosts fires only on
/// them; This Mac's Chrome capture and the agent transports apply no host filter.
#[test]
fn matching_rule_on_applies_the_routed_host_filter() {
    let set = compile_rules(
        &[ov_rule("**/v1/users", |r| {
            r.name = "prod".into();
            r.routed_hosts = strs(&["API.Prod.com:443"]);
        })],
        true,
    );
    let cases = [
        (
            "another host on the device proxy",
            "https://api.staging.com/v1/users",
            "emulator-5554",
            TRANSPORT_MITM_PROXY,
            false,
        ),
        (
            "the routed host, any case and port",
            "https://api.prod.com:443/v1/users",
            "emulator-5554",
            TRANSPORT_MITM_PROXY,
            true,
        ),
        (
            "This Mac's browser is not filtered",
            "http://localhost:3000/v1/users",
            "mac",
            TRANSPORT_MITM_PROXY,
            true,
        ),
        (
            "the agent is not filtered",
            "https://api.staging.com/v1/users",
            "emulator-5554",
            TRANSPORT_ANDROID_AGENT,
            true,
        ),
    ];
    for (name, url, device, tr, want) in cases {
        let got = set.matching_rule_on(url, "GET", tr, device).is_some();
        assert_eq!(got, want, "{name}: matched = {got}, want {want}");
    }
    for (host, want) in [("A.com:443", "a.com"), ("[::1]:8080", "::1"), ("::1", "::1"), ("a.com", "a.com")] {
        let got = normalize_filter_host(host);
        assert_eq!(
            got,
            want,
            "normalizeFilterHost({}) = {}, want {}",
            go_quote(host),
            go_quote(&got),
            go_quote(want)
        );
    }
}

/// MITM HTTPS debugging matches through the same active rules: a rule under a nested group fires
/// on the device proxy only while every group above it is on, and only on its routed hosts.
#[test]
fn nested_group_on_the_mitm_proxy() {
    let mut s = OverridesState {
        master_enabled: true,
        has_groups: true,
        groups: vec![
            OverrideGroup {
                id: GROUP_A.into(),
                name: "Checkout".into(),
                enabled: true,
                ..Default::default()
            },
            OverrideGroup {
                id: GROUP_B.into(),
                name: "Cards".into(),
                enabled: true,
                parent_id: GROUP_A.into(),
                ..Default::default()
            },
        ],
        rules: vec![ov_rule("**/v1/users", |r| {
            r.group_id = GROUP_B.into();
            r.routed_hosts = strs(&["api.prod.com"]);
        })],
        ..Default::default()
    };
    let mut v = test_net_viewer();
    v.state = NetState {
        has_selected_mode: true,
        selected_source_id: "mitm".into(),
        offered_source_ids: Some(strs(&["mitm"])),
        ..Default::default()
    };
    let matches = |v: &NetViewer, url: &str| {
        v.rules.matching_rule_on(url, "GET", v.transport(), &v.device.id).is_some()
    };
    assert_eq!(v.transport(), TRANSPORT_MITM_PROXY, "transport = {}", go_quote(v.transport().0));
    v.set_overrides(s.clone());
    assert!(
        matches(&v, "https://api.prod.com/v1/users") && !matches(&v, "https://api.staging.com/v1/users"),
        "with every group on, the rule should match only its routed host"
    );
    s.groups[0].enabled = false;
    v.set_overrides(s);
    assert!(
        !matches(&v, "https://api.prod.com/v1/users"),
        "a rule under a group whose parent is off matched on the MITM proxy"
    );
}

/// Go's decoder reads a lone or unpaired UTF-16 surrogate escape as U+FFFD and keeps the rule.
#[test]
fn rule_wire_lone_surrogate() {
    let text = r#"{"id":"0A1B2C3D-0000-4000-8000-00000000000A","name":"cut \ud83d","enabled":true,"matcher":{"pattern":"https://x/\udc00*","kind":"glob","methods":[]},"action":{"kind":"respond"}}"#;
    let rule: OverrideRule = unmarshal(text).unwrap();
    assert_eq!(rule.name, "cut \u{FFFD}");
    assert_eq!(rule.matcher.pattern, "https://x/\u{FFFD}*");
}

/// strings.ToLower maps each rune on its own: U+0130 lowers to "i", not "i\u{307}", so a host
/// with it still matches and seeds the plain lowercase host.
#[test]
fn match_go_case_mapping() {
    let f = url_facts_of("https://İstanbul.example/x").unwrap();
    assert_eq!(f.host, "istanbul.example");
    let m =
        RuleMatcher { pattern: "https://İstanbul.example/**".into(), kind: "glob".into(), methods: vec![] };
    assert_eq!(crate::overridematch::derived_routed_hosts(&m), strs(&["istanbul.example"]));
    let mut r = new_override_rule();
    r.matcher =
        RuleMatcher { pattern: "https://istanbul.example/**".into(), kind: "glob".into(), methods: vec![] };
    assert!(rule_matches(&r, "https://İstanbul.example/x", "GET"));
    assert!(lower_set(&strs(&["İ.example"])).contains_key("i.example"));
}

/// json.Unmarshal decodes a repeated key each time: an earlier value of the wrong type drops
/// the rule, a ruleScope merges, and a slice decodes into the one the earlier key left.
#[test]
fn rule_wire_repeated_keys() {
    let id = r#""id":"6f1c0b5e-1111-4222-8333-944455556666","createdAt":"2026-01-01T00:00:00.000Z""#;
    let rule = |name: &str, matcher: &str, scope: &str, headers: &str, hosts: &str| {
        format!(
            r#"[{{"id":"6F1C0B5E-1111-4222-8333-944455556666","name":"{name}","enabled":true,"matcher":{matcher},"scope":{scope},"action":{{"kind":"respond","respond":{{"statusCode":200,"headers":{headers},"body":{{"kind":"none"}}}}}},"delayMillis":0,"createdAt":"2026-01-01T00:00:00.000Z","divertHosts":{hosts}}}]"#
        )
    };
    let glob = r#"{"pattern":"","kind":"glob","methods":[]}"#;
    let no_scope = r#"{"deviceIDs":[],"appIDs":[]}"#;
    let json_header = r#"[{"name":"Content-Type","value":"application/json"}]"#;
    let cases: Vec<(String, String)> = vec![
        (r#""enabled":"x","enabled":true,"matcher":{"pattern":"a","kind":"glob"}"#.into(), "[]".into()),
        (r#""matcher":{"kind":"bogus"},"matcher":{"pattern":"a","kind":"glob"}"#.into(), "[]".into()),
        (r#""enabled":false,"enabled":null,"name":"n""#.into(), rule("n", glob, no_scope, json_header, "[]")),
        (
            r#""scope":{"deviceIDs":["a","x"]},"scope":{"appIDs":["b"]}"#.into(),
            rule("", glob, r#"{"deviceIDs":["a","x"],"appIDs":["b"]}"#, json_header, "[]"),
        ),
        (
            r#""scope":{"deviceIDs":["a"]},"scope":null,"scope":{"appIDs":["b"]}"#.into(),
            rule("", glob, r#"{"deviceIDs":[],"appIDs":["b"]}"#, json_header, "[]"),
        ),
        (r#""scope":{"deviceIDs":["a"],"deviceIDs":[1]}"#.into(), "[]".into()),
        (
            r#""action":{"respond":{"headers":[{"name":"a","value":"b"},{"name":"q","value":"r"}],"headers":[{"name":"c"}],"headers":[{"name":"x"},{"name":"y"}]}}"#.into(),
            rule("", glob, no_scope, r#"[{"name":"x","value":"b"},{"name":"y","value":"r"}]"#, "[]"),
        ),
        (
            r#""action":{"respond":{"headers":[{"name":"a","value":"b"}],"headers":[{"name":null,"value":"z"}],"headers":[null]}}"#.into(),
            rule("", glob, no_scope, r#"[{"name":"a","value":"z"}]"#, "[]"),
        ),
        (
            r#""action":{"respond":{"headers":[{"name":"a","value":"b"}],"headers":null,"headers":[{"name":"c"}]}}"#.into(),
            rule("", glob, no_scope, r#"[{"name":"c","value":""}]"#, "[]"),
        ),
        (
            r#""divertHosts":["a","b"],"divertHosts":[],"divertHosts":["c",null]"#.into(),
            rule("", glob, no_scope, json_header, r#"["c",""]"#),
        ),
        (
            r#""matcher":{"methods":["GET","PUT"],"methods":[null]}"#.into(),
            rule("", r#"{"pattern":"","kind":"glob","methods":["GET"]}"#, no_scope, json_header, "[]"),
        ),
    ];
    for (input, want) in cases {
        let state = unmarshal::<OverridesState>(&format!(r#"{{"rules":[{{{id},{input}}}]}}"#)).unwrap();
        assert_eq!(marshal(&state.rules).unwrap(), want, "input {input}");
    }
}

/// The editor maps case per rune, as Go's strings.ToLower and strings.ToUpper do: a typed host
/// keeps one rune for 'İ', a method keeps 'ß', and an id with 'ß' still finds its shadowed entry.
#[test]
fn editor_case_mapping_is_per_rune() {
    let mut d = RuleDraft::default();
    d.hosts.set("İSTANBUL.com, Foo");
    assert_eq!(d.parsed_hosts(), strs(&["istanbul.com", "foo"]));
    d.hosts.set("İZMİR.example, A.com");
    assert_eq!(d.parsed_hosts(), strs(&["izmir.example", "a.com"]));

    let mut v = test_net_viewer();
    v.open_editor(ov_rule("https://a.com/x", |r| r.matcher.methods = strs(&["ßget"])), false, "");
    let methods: Vec<String> =
        v.ovui.draft.as_ref().map(|d| d.methods.keys().cloned().collect()).unwrap_or_default();
    assert_eq!(methods, strs(&["ßGET"]));

    let mut f = super::overrideslist_test::overrides_list_viewer();
    let mut first = ov_rule("https://api.example.com/x", |r| r.name = "First".into());
    first.id = "geßtalt-1".into();
    let mut second = ov_rule("https://api.example.com/x", |r| r.name = "Second".into());
    second.id = "geßtalt-2".into();
    f.set_overrides(OverridesState {
        rules: vec![first, second],
        master_enabled: true,
        ..Default::default()
    });
    let flagged: Vec<String> = f
        .list_box(40, 120)
        .map(|b| b.rows)
        .unwrap_or_default()
        .iter()
        .map(|row| super::logs_test::SGR.replace_all(row, "").to_string())
        .filter(|plain| plain.contains("shadowed"))
        .collect();
    assert!(flagged.len() == 1 && flagged[0].contains("Second"), "rows flagged shadowed: {flagged:?}");
}

/// An opaque URL whose escapes decode to bytes that are not UTF-8 is still decoded, as Go's
/// url.PathUnescape does: the byte 0xff shows as U+FFFD, not as the escaped "%ff".
#[test]
fn test_decoded_url_path_opaque_non_utf8() {
    assert_eq!(decoded_url_path("x:%ff"), "\u{FFFD}");
    let txn = NetTransaction {
        method: "POST".into(),
        url: "x:%ff".into(),
        scheme: "https".into(),
        host: "h".into(),
        ..Default::default()
    };
    assert_eq!(txn.path(), "\u{FFFD}");
    assert_eq!(seed_name(&txn), "POST \u{FFFD}");
}

/// A JACA_OVERRIDES_DIR that is not UTF-8 is still used, as Go's os.Getenv returns its bytes.
#[test]
fn test_overrides_dir_non_utf8_env() {
    use std::os::unix::ffi::OsStrExt;
    let raw = std::ffi::OsStr::from_bytes(b"/tmp/t\xff");
    let _env = EnvGuard::unset("JACA_OVERRIDES_DIR");
    // SAFETY: tests run one at a time (RUST_TEST_THREADS=1); the guard restores the old value.
    unsafe { std::env::set_var("JACA_OVERRIDES_DIR", raw) };
    assert_eq!(overrides_dir(), std::path::PathBuf::from(raw));
    assert_eq!(override_bodies_dir(), std::path::PathBuf::from(raw).join("bodies"));
}

/// The body check refuses JSON nested deeper than 10000 levels, as Go's json.Valid does: the line
/// under the body turns to the caution, and Format leaves the body alone.
#[test]
fn body_status_json_depth_limit() {
    let nested = |n: usize| "[".repeat(n) + &"]".repeat(n);
    let mut d = RuleDraft::default();
    d.body.set(&nested(10000));
    assert!(valid_json_document(&nested(10000)));
    assert_eq!(d.body_status(), ("Valid JSON · 19.5 KB".to_string(), false));

    let deep = nested(10001);
    d.body.set(&deep);
    assert!(!valid_json_document(&deep));
    assert_eq!(d.body_status(), ("Not valid JSON · 19.5 KB — saved anyway".to_string(), true));
    d.format();
    assert_eq!(d.body.string(), deep);

    // Brackets inside strings don't count.
    let in_string = format!("[\"{}\\\"{}\"]", "[".repeat(20000), "{".repeat(20000));
    assert!(valid_json_document(&in_string));
}

#[test]
fn started_at_keeps_its_value_on_a_later_null() {
    // Go's time.Time.UnmarshalJSON ignores a null, so a repeated startedAt key keeps the earlier
    // value. finishedAt is a *time.Time, so a null there sets it to nil.
    let raw = r#"[{"id":"a","startedAt":"2024-01-01T00:00:00Z","startedAt":null,"finishedAt":"2024-01-01T00:00:01Z"}]"#;
    let want = go_time::parse(go_time::RFC3339, "2024-01-01T00:00:00Z").unwrap();

    let (txns, err) = decode_txns(raw);
    assert!(err.is_none());
    assert_eq!(txns[0].started_at, want);
    assert_eq!(txns[0].duration(), Some(chrono::TimeDelta::seconds(1)));

    let txns: Vec<NetTransaction> = unmarshal(raw).unwrap();
    assert_eq!(txns[0].started_at, want);

    let only_null: Vec<NetTransaction> = unmarshal(r#"[{"id":"a","startedAt":null}]"#).unwrap();
    assert_eq!(only_null[0].started_at, go_zero_time());

    let reset: Vec<NetTransaction> =
        unmarshal(r#"[{"id":"a","startedAt":"2024-01-01T00:00:00Z","finishedAt":"2024-01-01T00:00:01Z","finishedAt":null}]"#)
            .unwrap();
    assert_eq!(reset[0].finished_at, None);
}
