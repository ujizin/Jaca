//! Port of overrideshadow_test.go.

use std::collections::HashMap;

use super::*;
use crate::*;

/// shadow_rule is an enabled rule on a pattern.
fn shadow_rule(name: &str, pattern: &str, methods: &[&str], hosts: &[&str]) -> OverrideRule {
    let mut r = new_override_rule();
    r.name = name.into();
    r.matcher.pattern = pattern.into();
    r.matcher.methods = methods.iter().map(|s| s.to_string()).collect();
    r.routed_hosts = hosts.iter().map(|s| s.to_string()).collect();
    r
}

/// shadowed_names is which rule shadows which, by name.
fn shadowed_names(rules: &[OverrideRule]) -> HashMap<String, String> {
    let mut names = HashMap::new();
    for r in rules {
        names.insert(r.id.to_uppercase(), r.name.clone());
    }
    let mut out = HashMap::new();
    for (id, winner) in compile_rules(rules, true).shadowed_by() {
        out.insert(names.get(&id).cloned().unwrap_or_default(), winner.name);
    }
    out
}

/// The cases of OverrideBundleTests.test_shadowing_flagsALaterRuleAnEarlierOneAlwaysWins.
#[test]
fn shadowed_by() {
    let url = "https://api.example.com/v1/orders";
    let mut off = shadow_rule("a", url, &[], &[]);
    off.enabled = false;
    let b_wins = HashMap::from([("b".to_string(), "a".to_string())]);
    let cases = [
        (
            "the same pattern",
            vec![shadow_rule("a", url, &[], &[]), shadow_rule("b", url, &[], &[])],
            b_wins.clone(),
        ),
        (
            "a wildcard that matches the later URL",
            vec![shadow_rule("a", "**/v1/orders", &[], &[]), shadow_rule("b", url, &[], &[])],
            b_wins.clone(),
        ),
        (
            "two wildcards that only overlap",
            vec![shadow_rule("a", "**/v1/*", &[], &[]), shadow_rule("b", "**/v1/orders", &[], &[])],
            HashMap::new(),
        ),
        (
            "the later rule also answers other methods",
            vec![shadow_rule("a", url, &["GET"], &[]), shadow_rule("b", url, &[], &[])],
            HashMap::new(),
        ),
        (
            "a method the earlier rule answers",
            vec![shadow_rule("a", url, &[], &[]), shadow_rule("b", url, &["POST"], &[])],
            b_wins.clone(),
        ),
        (
            "the earlier rule's routed hosts",
            vec![shadow_rule("a", url, &[], &["other.example.com"]), shadow_rule("b", url, &[], &[])],
            HashMap::new(),
        ),
        ("an off rule wins nothing", vec![off.clone(), shadow_rule("b", url, &[], &[])], HashMap::new()),
    ];
    for (name, rules, want) in cases {
        let got = shadowed_names(&rules);
        assert_eq!(got, want, "{name}: {got:?}, want {want:?}");
    }
}

/// The list shows "shadowed" on a rule an earlier one always wins over.
#[test]
fn overrides_list_flags_a_shadowed_rule() {
    let mut v = overrides_list_viewer();
    let rules = vec![
        shadow_rule("First", "https://api.example.com/x", &[], &[]),
        shadow_rule("Second", "https://api.example.com/x", &[], &[]),
    ];
    v.set_overrides(OverridesState { rules, master_enabled: true, ..Default::default() });
    let mut flagged = Vec::new();
    for row in v.list_box(40, 120).map(|b| b.rows).unwrap_or_default() {
        let plain = SGR.replace_all(&row, "").to_string();
        if plain.contains("shadowed") {
            flagged.push(plain);
        }
    }
    assert!(
        flagged.len() == 1 && flagged[0].contains("Second"),
        "rows flagged shadowed: {flagged:?}, want the Second rule's only"
    );
}
