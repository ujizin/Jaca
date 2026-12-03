//! Port of overrideshadow.go.

use std::collections::HashMap;

use crate::*;

impl RuleSet {
    /// shadowed_by is OverrideShadowing.shadowedBy: for each active rule that an earlier active
    /// rule always wins over, that earlier rule, by the uppercase id of the later one. It flags a
    /// rule when an earlier rule has the same pattern, or when the later rule's pattern is a URL
    /// with no wildcard that the earlier rule matches. Two wildcard patterns that only overlap
    /// are not flagged.
    pub fn shadowed_by(&self) -> HashMap<String, OverrideRule> {
        let mut out = HashMap::new();
        for (i, later) in self.rules.iter().enumerate() {
            for earlier in &self.rules[..i] {
                if wins_over(earlier, later) {
                    out.insert(cw_go_upper(&later.rule.id), earlier.rule.clone());
                    break;
                }
            }
        }
        out
    }
}

/// wins_over is whether earlier matches every request later matches, on every device, app and
/// transport later applies to (OverrideShadowing.wins).
pub fn wins_over(earlier: &CompiledRule, later: &CompiledRule) -> bool {
    let (a, b) = (&earlier.rule, &later.rule);
    if !covers_set(&a.matcher.methods, &b.matcher.methods)
        || !covers_set(&a.scope.device_ids, &b.scope.device_ids)
        || !covers_set(&a.scope.app_ids, &b.scope.app_ids)
    {
        return false;
    }
    let earlier_hosts = lower_set(&a.routed_hosts);
    if matcher_kind(&a.matcher) == matcher_kind(&b.matcher) && a.matcher.pattern == b.matcher.pattern {
        // Under a device's MITM proxy a rule with routed hosts fires on those hosts only.
        return earlier_hosts.is_empty()
            || (!b.routed_hosts.is_empty() && subset_of(&lower_set(&b.routed_hosts), &earlier_hosts));
    }
    if matcher_kind(&b.matcher) == "regex" || b.matcher.pattern.contains('*') {
        return false;
    }
    let Some(facts) = url_facts_of(&b.matcher.pattern) else {
        return false;
    };
    if !earlier_hosts.is_empty() && !earlier_hosts.get(&facts.host).copied().unwrap_or(false) {
        return false;
    }
    let mut method = "GET".to_string();
    if !b.matcher.methods.is_empty() {
        let mut methods = b.matcher.methods.clone();
        methods.sort();
        method = methods.swap_remove(0);
    }
    earlier.matches(&facts, &method)
}

/// covers_set: an empty outer set means "any" and covers everything; otherwise it must hold
/// every value of a non-empty inner set.
pub fn covers_set(outer: &[String], inner: &[String]) -> bool {
    if outer.is_empty() {
        return true;
    }
    !inner.is_empty() && subset_of(&to_set(inner), &to_set(outer))
}

pub fn to_set(list: &[String]) -> HashMap<String, bool> {
    let mut set = HashMap::new();
    for s in list {
        set.insert(s.clone(), true);
    }
    set
}

pub fn lower_set(list: &[String]) -> HashMap<String, bool> {
    let mut set = HashMap::new();
    for s in list {
        set.insert(cw_go_lower(s), true);
    }
    set
}

pub fn subset_of(inner: &HashMap<String, bool>, outer: &HashMap<String, bool>) -> bool {
    for s in inner.keys() {
        if !outer.get(s).copied().unwrap_or(false) {
            return false;
        }
    }
    true
}

/// matcher_kind is the matcher's kind, "glob" when it is unset.
pub fn matcher_kind(m: &RuleMatcher) -> String {
    if m.kind.is_empty() {
        return "glob".to_string();
    }
    m.kind.clone()
}
