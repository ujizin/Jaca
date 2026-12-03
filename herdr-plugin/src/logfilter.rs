//! Port of logfilter.go: a log line as jacad sends it, and the log tab's filter.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::*;

/// LogLine mirrors LogLine's wire format (Sources/Core/Logs/LogLineWire.swift).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LogLine {
    #[serde(rename = "s")]
    pub seq: u64,
    #[serde(rename = "t")]
    pub time: f64,
    #[serde(rename = "l")]
    pub level: i64,
    #[serde(rename = "g")]
    pub tag: String,
    #[serde(rename = "p")]
    pub pid: i32,
    #[serde(rename = "m")]
    pub message: String,
    /// the line as the device printed it; omitted when it equals message
    #[serde(rename = "r")]
    pub raw: String,
    #[serde(rename = "n")]
    pub process: String,
    #[serde(rename = "mk")]
    pub marker: bool,
    #[serde(rename = "mc")]
    pub critical: bool,
    #[serde(rename = "co")]
    pub console: bool,
}

/// LEVEL_SHORT matches LogLevel.short.
pub const LEVEL_SHORT: &[&str] = &["V", "D", "I", "W", "E", "F"];

/// LogFilter is the part of LogFilter (Sources/Core/Logs/LogFilter.swift) a pane sets: the same
/// fields, defaults and matching order as the app's log tab. Call compile after changing query
/// or is_regex.
#[derive(Debug, Clone, Default)]
pub struct LogFilter {
    pub min_level: i64,
    /// free text or regex over tag + message
    pub query: String,
    pub is_regex: bool,
    pub hide_system_logs: bool,
    /// the targeted package's PIDs; None = all
    pub pids: Option<HashMap<i32, bool>>,

    pub lowered: String,
    /// None when is_regex is off or the pattern is invalid
    pub re: Option<regex::Regex>,
}

impl LogFilter {
    pub fn compile(&mut self) {
        self.lowered = cw_go_lower(&self.query);
        self.re = None;
        if self.is_regex && !self.query.is_empty() {
            self.re = go_regex::compile(&format!("(?i){}", self.query)).ok();
        }
    }

    pub fn matches(&self, l: &LogLine) -> bool {
        if l.marker {
            // Jaca markers are never filtered out
            return true;
        }
        if self.hide_system_logs && l.tag.starts_with("com.apple") {
            return false;
        }
        if l.level < self.min_level {
            return false;
        }
        // Console (stdout/print) lines carry no pid but belong to the targeted app.
        if let Some(pids) = &self.pids
            && !l.console
            && !pids.get(&l.pid).copied().unwrap_or(false)
        {
            return false;
        }
        if self.query.is_empty() {
            return true;
        }
        if self.is_regex {
            // An invalid pattern matches nothing.
            return self.re.as_ref().is_some_and(|re| re.is_match(&format!("{} {}", l.tag, l.message)));
        }
        cw_go_lower(&l.message).contains(&self.lowered) || cw_go_lower(&l.tag).contains(&self.lowered)
    }
}
