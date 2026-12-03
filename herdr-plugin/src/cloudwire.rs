//! Port of cloudwire.go.
//!
//! The Cloud Logging wire format: what the daemon's cloud.* methods take and return and what it
//! publishes on cloud.state and the per-session topics (Sources/Core/Daemon/Areas/CloudArea.swift
//! and Sources/Core/CloudLogging).
//!
//! Decoding follows the Swift decoders: a missing or null key takes the Swift default, and what
//! Swift requires (a project's projectID, an entry's seq) is required here. Encoding writes the
//! keys the app writes, with "" standing for a Swift nil, so a value read from the daemon goes
//! back as it came.
//!
//! Every Go map here is a `BTreeMap`: json.Marshal writes map keys sorted, and every reader of
//! these maps either looks keys up or sorts them anyway.
//!
//! Each hand-written Deserialize reads the value's raw text first and decodes it again with
//! unmarshal, as Go's UnmarshalJSON gets the raw bytes and calls json.Unmarshal. So a JSON null
//! reaches the Go logic too, as it does in Go.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;

use crate::*;

pub const CLOUD_STATE_TOPIC: &str = "cloud.state";

/// cloud_topics is CloudArea's per-session topics: live entries, older pages and stream state.
/// The id is a UUID in the uppercase form the daemon prints.
pub fn cloud_topics(session_id: &str) -> (String, String, String) {
    let id = cw_go_upper(session_id);
    (format!("cloud.entries.{id}"), format!("cloud.older.{id}"), format!("cloud.sstate.{id}"))
}

// The states of CloudAuthState.
pub const CLOUD_AUTH_UNKNOWN: &str = "unknown";
pub const CLOUD_AUTH_NOT_INSTALLED: &str = "notInstalled";
pub const CLOUD_AUTH_NOT_AUTHENTICATED: &str = "notAuthenticated";
pub const CLOUD_AUTH_AUTHENTICATED: &str = "authenticated";

/// CloudAuthState mirrors CloudAuthState: gcloud detection and sign-in. Account is set only when
/// authenticated. A state from a newer build, and the zero value, read as unknown.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudAuthState {
    pub state: String,
    pub account: String,
}

/// The keys of an auth state, as Go's anonymous structs write and read them.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct AuthStateKeys {
    #[serde(rename = "state")]
    state: String,
    #[serde(rename = "account", skip_serializing_if = "Option::is_none", deserialize_with = "some_value")]
    account: Option<String>,
}

impl Serialize for CloudAuthState {
    /// Go's MarshalJSON.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let keys = match self.state.as_str() {
            CLOUD_AUTH_AUTHENTICATED => {
                AuthStateKeys { state: self.state.clone(), account: Some(self.account.clone()) }
            }
            CLOUD_AUTH_NOT_INSTALLED | CLOUD_AUTH_NOT_AUTHENTICATED => {
                AuthStateKeys { state: self.state.clone(), account: None }
            }
            _ => AuthStateKeys { state: CLOUD_AUTH_UNKNOWN.to_string(), account: None },
        };
        keys.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CloudAuthState {
    /// Go's UnmarshalJSON.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = raw_text(deserializer)?;
        let raw: AuthStateKeys = unmarshal(raw.get()).map_err(de_error)?;
        Ok(match raw.state.as_str() {
            CLOUD_AUTH_AUTHENTICATED => {
                CloudAuthState { state: raw.state.clone(), account: raw.account.unwrap_or_default() }
            }
            CLOUD_AUTH_NOT_INSTALLED | CLOUD_AUTH_NOT_AUTHENTICATED => {
                CloudAuthState { state: raw.state.clone(), account: String::new() }
            }
            _ => CloudAuthState { state: CLOUD_AUTH_UNKNOWN.to_string(), account: String::new() },
        })
    }
}

// The results of CloudAddResult.
pub const CLOUD_ADD_ADDED: &str = "added";
pub const CLOUD_ADD_ALREADY_EXISTS: &str = "alreadyExists";
pub const CLOUD_ADD_FAILURE: &str = "failure";

/// CloudAddResult mirrors CloudAddProjectResult, what cloud.addProject returns. Message is set
/// only for a failure. Anything that isn't added or alreadyExists reads as a failure.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudAddResult {
    pub result: String,
    pub message: String,
}

/// The keys of an add result, as Go's anonymous structs write and read them.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct AddResultKeys {
    #[serde(rename = "result")]
    result: String,
    #[serde(rename = "message", skip_serializing_if = "Option::is_none", deserialize_with = "some_value")]
    message: Option<String>,
}

impl Serialize for CloudAddResult {
    /// Go's MarshalJSON.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let keys = match self.result.as_str() {
            CLOUD_ADD_ADDED | CLOUD_ADD_ALREADY_EXISTS => {
                AddResultKeys { result: self.result.clone(), message: None }
            }
            _ => AddResultKeys { result: CLOUD_ADD_FAILURE.to_string(), message: Some(self.message.clone()) },
        };
        keys.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CloudAddResult {
    /// Go's UnmarshalJSON.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = raw_text(deserializer)?;
        let raw: AddResultKeys = unmarshal(raw.get()).map_err(de_error)?;
        Ok(match raw.result.as_str() {
            CLOUD_ADD_ADDED | CLOUD_ADD_ALREADY_EXISTS => {
                CloudAddResult { result: raw.result.clone(), message: String::new() }
            }
            _ => CloudAddResult {
                result: CLOUD_ADD_FAILURE.to_string(),
                message: raw.message.unwrap_or_default(),
            },
        })
    }
}

/// LabelExampleRule mirrors LabelExampleRule: how many example values of a label key the SQL
/// assistant gets. A missing count is 1, and a count below 1 reads as 1.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct LabelExampleRule {
    #[serde(rename = "all")]
    pub all: bool,
    #[serde(rename = "count")]
    pub count: i64,
}

impl<'de> Deserialize<'de> for LabelExampleRule {
    /// Go's UnmarshalJSON.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Raw {
            #[serde(rename = "all")]
            all: bool,
            #[serde(rename = "count")]
            count: Option<i64>,
        }
        let raw = raw_text(deserializer)?;
        let raw: Raw = unmarshal(raw.get()).map_err(de_error)?;
        let mut r = LabelExampleRule { all: raw.all, count: 1 };
        if let Some(count) = raw.count
            && count > 1
        {
            r.count = count;
        }
        Ok(r)
    }
}

/// CloudProject mirrors CloudProject: a configured GCP project and its per-project state. The
/// maps are keyed by full log name, with "" for the project-wide bucket used when no log name
/// is selected. SelectedLogName is "" when all logs are selected.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudProject {
    pub project_id: String,
    pub display_name: String,
    pub selected_log_name: String,
    pub log_names: Vec<String>,
    pub label_keys_by_log_name: BTreeMap<String, Vec<String>>,
    pub favorite_label_keys_by_log_name: BTreeMap<String, Vec<String>>,
    pub label_example_rules_by_log_name: BTreeMap<String, BTreeMap<String, LabelExampleRule>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudProjectWire {
    #[serde(rename = "projectID")]
    pub project_id: Option<String>,
    #[serde(rename = "displayName")]
    pub display_name: String,
    #[serde(rename = "selectedLogName", skip_serializing_if = "String::is_empty")]
    pub selected_log_name: String,
    #[serde(rename = "logNames", deserialize_with = "null_default")]
    pub log_names: Vec<String>,
    #[serde(rename = "labelKeysByLogName", deserialize_with = "null_default")]
    pub label_keys_by_log_name: BTreeMap<String, Vec<String>>,
    #[serde(rename = "favoriteLabelKeysByLogName", deserialize_with = "null_default")]
    pub favorite_label_keys_by_log_name: BTreeMap<String, Vec<String>>,
    #[serde(rename = "labelExampleRulesByLogName", deserialize_with = "null_default")]
    pub label_example_rules_by_log_name: BTreeMap<String, BTreeMap<String, LabelExampleRule>>,
}

impl Serialize for CloudProject {
    /// Go's MarshalJSON.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // The app writes {} for an empty dictionary, never null: a BTreeMap always encodes as
        // an object, and a Vec as an array.
        let wire = CloudProjectWire {
            project_id: Some(self.project_id.clone()),
            display_name: self.display_name.clone(),
            selected_log_name: self.selected_log_name.clone(),
            log_names: self.log_names.clone(),
            label_keys_by_log_name: self.label_keys_by_log_name.clone(),
            favorite_label_keys_by_log_name: self.favorite_label_keys_by_log_name.clone(),
            label_example_rules_by_log_name: self.label_example_rules_by_log_name.clone(),
        };
        wire.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CloudProject {
    /// Go's UnmarshalJSON.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = raw_text(deserializer)?;
        let wire: CloudProjectWire = unmarshal(raw.get()).map_err(de_error)?;
        let Some(project_id) = wire.project_id else {
            return Err(crate::go_json::go_error("cloud project without a projectID"));
        };
        Ok(CloudProject {
            project_id,
            display_name: wire.display_name,
            selected_log_name: wire.selected_log_name,
            log_names: wire.log_names,
            label_keys_by_log_name: wire.label_keys_by_log_name,
            favorite_label_keys_by_log_name: wire.favorite_label_keys_by_log_name,
            label_example_rules_by_log_name: wire.label_example_rules_by_log_name,
        })
    }
}

impl CloudProject {
    /// title is CloudProject.title: the display name if set, else the project id.
    pub fn title(&self) -> String {
        if self.display_name.is_empty() {
            return self.project_id.clone();
        }
        self.display_name.clone()
    }

    /// label_keys is CloudProject.currentLabelKeys: the keys detected for the selected log name,
    /// or for the project-wide bucket when none is selected.
    pub fn label_keys(&self) -> Vec<String> {
        self.label_keys_by_log_name.get(&self.selected_log_name).cloned().unwrap_or_default()
    }

    /// favorite_label_keys is CloudProject.currentFavoriteLabelKeys.
    pub fn favorite_label_keys(&self) -> Vec<String> {
        self.favorite_label_keys_by_log_name.get(&self.selected_log_name).cloned().unwrap_or_default()
    }
}

// The match modes of a condition (CloudMatchMode).
pub const CLOUD_MATCH_CONTAINS: &str = "contains";
pub const CLOUD_MATCH_EXACT: &str = "exact";
pub const CLOUD_MATCH_REGEX: &str = "regex";
pub const CLOUD_MATCH_NOT_CONTAINS: &str = "notContains";

/// CLOUD_MATCH_MODES is CloudMatchMode.allCases, in the app's order.
pub const CLOUD_MATCH_MODES: &[&str] =
    &[CLOUD_MATCH_CONTAINS, CLOUD_MATCH_EXACT, CLOUD_MATCH_REGEX, CLOUD_MATCH_NOT_CONTAINS];

// The label namespaces of a label condition (LabelScope): labels.<key> or resource.labels.<key>.
pub const LABEL_SCOPE_ENTRY: &str = "entry";
pub const LABEL_SCOPE_RESOURCE: &str = "resource";

pub fn is_cloud_match_mode(mode: &str) -> bool {
    contains_string(CLOUD_MATCH_MODES, mode)
}

/// wire_uuid reads a condition's or template's id as Swift's UUID decoder does: a missing id is a
/// new one, and text that isn't a UUID is an error. The id is kept uppercase, as the app
/// writes it.
pub fn wire_uuid(id: Option<&str>) -> Res<String> {
    let Some(id) = id else {
        return Ok(new_uuid());
    };
    if !is_uuid(id) {
        return Err(format!("{} is not a UUID", go_quote(id)).into());
    }
    Ok(cw_go_upper(id))
}

/// TextCondition mirrors TextCondition: one textPayload condition. A missing mode is contains.
/// A mode this build doesn't know fails the decode, as it does in the app.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextCondition {
    pub id: String,
    pub mode: String,
    pub value: String,
}

/// new_text_condition is TextCondition(): a new id and the contains mode.
pub fn new_text_condition() -> TextCondition {
    TextCondition { id: new_uuid(), mode: CLOUD_MATCH_CONTAINS.to_string(), value: String::new() }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextConditionWire {
    #[serde(rename = "id")]
    pub id: Option<String>,
    #[serde(rename = "mode")]
    pub mode: Option<String>,
    #[serde(rename = "value")]
    pub value: String,
}

impl Serialize for TextCondition {
    /// Go's MarshalJSON writes an id and a mode even for a condition built without them, since
    /// the daemon rejects a query that has either missing or empty.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (mut id, mut mode) = (self.id.clone(), self.mode.clone());
        if id.is_empty() {
            id = new_uuid();
        }
        if mode.is_empty() {
            mode = CLOUD_MATCH_CONTAINS.to_string();
        }
        TextConditionWire { id: Some(id), mode: Some(mode), value: self.value.clone() }.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for TextCondition {
    /// Go's UnmarshalJSON.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = raw_text(deserializer)?;
        let wire: TextConditionWire = unmarshal(raw.get()).map_err(de_error)?;
        let id = wire_uuid(wire.id.as_deref()).map_err(de_error)?;
        let mode = string_or(wire.mode.as_deref(), CLOUD_MATCH_CONTAINS);
        if !is_cloud_match_mode(&mode) {
            return Err(crate::go_json::go_error(format!("unknown match mode {}", go_quote(&mode))));
        }
        Ok(TextCondition { id, mode, value: wire.value })
    }
}

/// LabelCondition mirrors LabelCondition: one label condition. A missing scope is entry and a
/// missing mode is exact. An unknown scope or mode fails the decode, as it does in the app.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LabelCondition {
    pub id: String,
    pub key: String,
    pub scope: String,
    pub mode: String,
    pub value: String,
}

/// new_label_condition is LabelCondition(): a new id, the entry scope and the exact mode.
pub fn new_label_condition() -> LabelCondition {
    LabelCondition {
        id: new_uuid(),
        scope: LABEL_SCOPE_ENTRY.to_string(),
        mode: CLOUD_MATCH_EXACT.to_string(),
        ..Default::default()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LabelConditionWire {
    #[serde(rename = "id")]
    pub id: Option<String>,
    #[serde(rename = "key")]
    pub key: String,
    #[serde(rename = "scope")]
    pub scope: Option<String>,
    #[serde(rename = "mode")]
    pub mode: Option<String>,
    #[serde(rename = "value")]
    pub value: String,
}

impl Serialize for LabelCondition {
    /// Go's MarshalJSON writes an id, a scope and a mode even for a condition built without them.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (mut id, mut scope, mut mode) = (self.id.clone(), self.scope.clone(), self.mode.clone());
        if id.is_empty() {
            id = new_uuid();
        }
        if scope.is_empty() {
            scope = LABEL_SCOPE_ENTRY.to_string();
        }
        if mode.is_empty() {
            mode = CLOUD_MATCH_EXACT.to_string();
        }
        LabelConditionWire {
            id: Some(id),
            key: self.key.clone(),
            scope: Some(scope),
            mode: Some(mode),
            value: self.value.clone(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for LabelCondition {
    /// Go's UnmarshalJSON.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = raw_text(deserializer)?;
        let wire: LabelConditionWire = unmarshal(raw.get()).map_err(de_error)?;
        let id = wire_uuid(wire.id.as_deref()).map_err(de_error)?;
        let scope = string_or(wire.scope.as_deref(), LABEL_SCOPE_ENTRY);
        if scope != LABEL_SCOPE_ENTRY && scope != LABEL_SCOPE_RESOURCE {
            return Err(crate::go_json::go_error(format!("unknown label scope {}", go_quote(&scope))));
        }
        let mode = string_or(wire.mode.as_deref(), CLOUD_MATCH_EXACT);
        if !is_cloud_match_mode(&mode) {
            return Err(crate::go_json::go_error(format!("unknown match mode {}", go_quote(&mode))));
        }
        Ok(LabelCondition { id, key: wire.key, scope, mode, value: wire.value })
    }
}

/// CloudQuery mirrors CloudLogQuery: the structured server-side query of one session.
/// TextCombineOr and LabelCombineOr say whether several conditions are OR-ed (true) or AND-ed.
/// A non-empty SeveritySet replaces MinSeverity. Severities are CloudSeverity raw values.
///
/// The app's empty query has TextCombineOr true, which the zero value doesn't: start from
/// new_cloud_query.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudQuery {
    pub text_conditions: Vec<TextCondition>,
    pub text_combine_or: bool,
    pub min_severity: Option<i64>,
    pub severity_set: Vec<i64>,
    pub label_conditions: Vec<LabelCondition>,
    pub label_combine_or: bool,
}

/// new_cloud_query is CloudLogQuery(): no conditions, text conditions OR-ed, label conditions
/// AND-ed.
pub fn new_cloud_query() -> CloudQuery {
    CloudQuery { text_combine_or: true, ..Default::default() }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudQueryWire {
    #[serde(rename = "textConditions", deserialize_with = "null_default")]
    pub text_conditions: Vec<TextCondition>,
    #[serde(rename = "textCombineOr")]
    pub text_combine_or: Option<bool>,
    #[serde(rename = "minSeverity", skip_serializing_if = "Option::is_none")]
    pub min_severity: Option<i64>,
    #[serde(rename = "severitySet", deserialize_with = "null_default")]
    pub severity_set: Vec<i64>,
    #[serde(rename = "labelConditions", deserialize_with = "null_default")]
    pub label_conditions: Vec<LabelCondition>,
    #[serde(rename = "labelCombineOr")]
    pub label_combine_or: bool,
}

impl Serialize for CloudQuery {
    /// Go's MarshalJSON.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        CloudQueryWire {
            text_conditions: self.text_conditions.clone(),
            text_combine_or: Some(self.text_combine_or),
            min_severity: self.min_severity,
            severity_set: self.severity_set.clone(),
            label_conditions: self.label_conditions.clone(),
            label_combine_or: self.label_combine_or,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CloudQuery {
    /// Go's UnmarshalJSON fails on a severity that isn't one of CloudSeverity's levels, as the
    /// app's decoder does: such a query can't be sent back to the daemon.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = raw_text(deserializer)?;
        let wire: CloudQueryWire = unmarshal(raw.get()).map_err(de_error)?;
        if let Some(sev) = wire.min_severity
            && !is_cloud_severity(sev)
        {
            return Err(crate::go_json::go_error(format!("unknown severity {sev}")));
        }
        for &sev in &wire.severity_set {
            if !is_cloud_severity(sev) {
                return Err(crate::go_json::go_error(format!("unknown severity {sev}")));
            }
        }
        Ok(CloudQuery {
            text_conditions: wire.text_conditions,
            text_combine_or: wire.text_combine_or.unwrap_or(true),
            min_severity: wire.min_severity,
            severity_set: wire.severity_set,
            label_conditions: wire.label_conditions,
            label_combine_or: wire.label_combine_or,
        })
    }
}

impl CloudQuery {
    /// is_empty is CloudLogQuery.isEmpty: no condition with a value, no severity floor above
    /// DEFAULT and no severity set.
    pub fn is_empty(&self) -> bool {
        for c in &self.text_conditions {
            if !c.value.is_empty() {
                return false;
            }
        }
        if let Some(sev) = self.min_severity
            && sev != 0
        {
            return false;
        }
        if !self.severity_set.is_empty() {
            return false;
        }
        for c in &self.label_conditions {
            if !c.key.is_empty() && !c.value.is_empty() {
                return false;
            }
        }
        true
    }
}

/// CLOUD_DEFAULT_MINUTES is the window of a new session: CloudStreamConfig's .last(minutes: 15).
pub const CLOUD_DEFAULT_MINUTES: i64 = 15;

/// CloudTimeRange mirrors CloudTimeRange: Minutes > 0 is the live "last N minutes", otherwise
/// the range is the one-shot fetch between Start and End.
///
/// The zero value is no range at all. Since the wire needs one, it encodes, and every method
/// reads it, as the default last 15 minutes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudTimeRange {
    pub minutes: i64,
    pub start: GoTime,
    pub end: GoTime,
}

/// The zero value: no minutes, and Go's zero time (go_zero_time, not chrono's epoch) for both
/// ends, so is_zero_time sees it.
impl Default for CloudTimeRange {
    fn default() -> Self {
        CloudTimeRange { minutes: 0, start: go_zero_time(), end: go_zero_time() }
    }
}

impl CloudTimeRange {
    /// normalized replaces the zero value with the default range.
    pub fn normalized(&self) -> CloudTimeRange {
        if self.minutes <= 0 && is_zero_time(&self.start) && is_zero_time(&self.end) {
            return CloudTimeRange { minutes: CLOUD_DEFAULT_MINUTES, ..Default::default() };
        }
        self.clone()
    }

    /// is_live is CloudTimeRange.isLive: a relative range streams, an absolute one is a finite
    /// fetch.
    pub fn is_live(&self) -> bool {
        self.normalized().minutes > 0
    }
}

impl Serialize for CloudTimeRange {
    /// Go's MarshalJSON.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let r = self.normalized();
        if r.minutes > 0 {
            let last = BTreeMap::from([("minutes", r.minutes)]);
            return BTreeMap::from([("last", last)]).serialize(serializer);
        }
        let between = BTreeMap::from([("start", wire_date(r.start)), ("end", wire_date(r.end))]);
        BTreeMap::from([("between", between)]).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CloudTimeRange {
    /// Go's UnmarshalJSON reads {"last":{"minutes":N}} or {"between":{"start":…,"end":…}}. A null
    /// leaves the range as it was. A last of less than a minute, which this type can't hold,
    /// reads as one minute.
    ///
    /// Serde can't leave a value as it was: a null here decodes as the zero value, and a struct
    /// that holds a CloudTimeRange reads its field as a KeepOnNull to keep its own default on
    /// null.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Last {
            #[serde(rename = "minutes")]
            minutes: Option<i64>,
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Between {
            #[serde(rename = "start")]
            start: Option<Box<RawValue>>,
            #[serde(rename = "end")]
            end: Option<Box<RawValue>>,
        }
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Wire {
            #[serde(rename = "last")]
            last: Option<Last>,
            #[serde(rename = "between")]
            between: Option<Between>,
        }
        let raw = raw_text(deserializer)?;
        if json_is_null(raw.get()) {
            return Ok(CloudTimeRange::default());
        }
        let wire: Wire = unmarshal(raw.get()).map_err(de_error)?;
        if let Some(Last { minutes: Some(minutes) }) = wire.last {
            return Ok(CloudTimeRange { minutes: minutes.max(1), ..Default::default() });
        }
        if let Some(between) = wire.between {
            let start = parse_wire_date(between.start.as_deref()).map_err(de_error)?;
            let end = parse_wire_date(between.end.as_deref()).map_err(de_error)?;
            return Ok(CloudTimeRange { minutes: 0, start, end });
        }
        Err(crate::go_json::go_error("time range is neither last nor between"))
    }
}

/// parse_wire_date reads a date as JSONDecoder.daemon does: ISO-8601 text, with or without
/// fractional seconds, or a number of seconds since 1970. None is a missing (or null) value.
pub fn parse_wire_date(raw: Option<&RawValue>) -> Res<GoTime> {
    let text = raw.map(RawValue::get).unwrap_or("");
    if let Ok(text) = unmarshal::<String>(text)
        && let Ok(t) = go_time::parse_rfc3339(&text)
    {
        return Ok(t);
    }
    if !text.is_empty()
        && !json_is_null(text)
        && let Ok(seconds) = unmarshal::<f64>(text)
    {
        return Ok(epoch_time(seconds));
    }
    Err("expected an ISO-8601 date".into())
}

/// epoch_time is Date(timeIntervalSince1970:), rounded to the microsecond: a double holds today's
/// dates to about a quarter of one, so the digits below it are noise that would turn .123 into
/// .122999. The time is in the local zone, as Go's time.Unix gives it.
pub fn epoch_time(seconds: f64) -> GoTime {
    let whole = seconds.trunc();
    let frac = seconds - whole;
    go_time::unix(whole as i64, ((frac * 1e6).round() as i64).saturating_mul(1000))
}

pub fn json_is_null(data: &str) -> bool {
    data.trim_matches(|c: char| c.is_ascii_whitespace()) == "null"
}

/// CloudStreamConfig mirrors CloudStreamConfig: the server-side query a session streams. LogName
/// is the full log name, "" for all logs. A non-blank RawFilter (from a Logs Explorer URL)
/// replaces LogName and Query.
///
/// The daemon requires projectID, query and timeRange, so all three are always written.
/// Decoding is more lenient: a missing query or timeRange takes the default of a new session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CloudStreamConfig {
    #[serde(rename = "projectID")]
    pub project_id: String,
    #[serde(rename = "query")]
    pub query: CloudQuery,
    #[serde(rename = "timeRange")]
    pub time_range: CloudTimeRange,
    #[serde(rename = "logName", skip_serializing_if = "String::is_empty")]
    pub log_name: String,
    #[serde(rename = "rawFilter", skip_serializing_if = "String::is_empty")]
    pub raw_filter: String,
}

/// new_cloud_stream_config is CloudStreamConfig(projectID:): an empty query over the last 15
/// minutes of all logs.
pub fn new_cloud_stream_config(project_id: &str) -> CloudStreamConfig {
    CloudStreamConfig {
        project_id: project_id.to_string(),
        query: new_cloud_query(),
        time_range: CloudTimeRange { minutes: CLOUD_DEFAULT_MINUTES, ..Default::default() },
        ..Default::default()
    }
}

/// StreamConfigPlain is Go's `plain` copy of CloudStreamConfig, started from
/// new_cloud_stream_config(""). The time range is an Option, so a null keeps the default.
#[derive(Deserialize)]
#[serde(default)]
struct StreamConfigPlain {
    #[serde(rename = "projectID")]
    project_id: String,
    #[serde(rename = "query")]
    query: CloudQuery,
    #[serde(rename = "timeRange")]
    time_range: KeepOnNull<CloudTimeRange>,
    #[serde(rename = "logName")]
    log_name: String,
    #[serde(rename = "rawFilter")]
    raw_filter: String,
}

impl Default for StreamConfigPlain {
    fn default() -> Self {
        let cfg = new_cloud_stream_config("");
        StreamConfigPlain {
            project_id: cfg.project_id,
            query: cfg.query,
            time_range: KeepOnNull(None),
            log_name: cfg.log_name,
            raw_filter: cfg.raw_filter,
        }
    }
}

impl<'de> Deserialize<'de> for CloudStreamConfig {
    /// Go's UnmarshalJSON: the keys present over new_cloud_stream_config("").
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = raw_text(deserializer)?;
        let out: StreamConfigPlain = unmarshal(raw.get()).map_err(de_error)?;
        Ok(CloudStreamConfig {
            project_id: out.project_id,
            query: out.query,
            time_range: out.time_range.0.unwrap_or_else(|| new_cloud_stream_config("").time_range),
            log_name: out.log_name,
            raw_filter: out.raw_filter,
        })
    }
}

/// CloudStreamState mirrors CloudStreamState, published on a session's state topic. IsLoading
/// is the first query being in flight, HasData the session's SQL database existing (it has been
/// started once). A missing hasMoreOlder is true.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CloudStreamState {
    #[serde(rename = "isRunning")]
    pub is_running: bool,
    #[serde(rename = "isLoading")]
    pub is_loading: bool,
    #[serde(rename = "statusMessage", skip_serializing_if = "String::is_empty")]
    pub status_message: String,
    #[serde(rename = "olderLoading")]
    pub older_loading: bool,
    #[serde(rename = "hasMoreOlder")]
    pub has_more_older: bool,
    #[serde(rename = "hasData")]
    pub has_data: bool,
}

/// StreamStatePlain is Go's `plain` copy of CloudStreamState, started with HasMoreOlder true.
#[derive(Deserialize)]
#[serde(default)]
struct StreamStatePlain {
    #[serde(rename = "isRunning")]
    is_running: bool,
    #[serde(rename = "isLoading")]
    is_loading: bool,
    #[serde(rename = "statusMessage")]
    status_message: String,
    #[serde(rename = "olderLoading")]
    older_loading: bool,
    /// None when every occurrence is null: json.Unmarshal leaves a bool unchanged on null, so it
    /// stays true.
    #[serde(rename = "hasMoreOlder")]
    has_more_older: KeepOnNull<bool>,
    #[serde(rename = "hasData")]
    has_data: bool,
}

impl Default for StreamStatePlain {
    fn default() -> Self {
        StreamStatePlain {
            is_running: false,
            is_loading: false,
            status_message: String::new(),
            older_loading: false,
            has_more_older: KeepOnNull(None),
            has_data: false,
        }
    }
}

impl<'de> Deserialize<'de> for CloudStreamState {
    /// Go's UnmarshalJSON: the keys present over a state with HasMoreOlder true.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = raw_text(deserializer)?;
        // A plain bool reads every occurrence of a repeated hasMoreOlder for its type, as Go does;
        // KeepOnNull reads only the last one that is not null.
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct TypeCheck {
            #[serde(rename = "hasMoreOlder")]
            _has_more_older: bool,
        }
        let out: StreamStatePlain = unmarshal(raw.get()).map_err(de_error)?;
        unmarshal::<TypeCheck>(raw.get()).map_err(de_error)?;
        Ok(CloudStreamState {
            is_running: out.is_running,
            is_loading: out.is_loading,
            status_message: out.status_message,
            older_loading: out.older_loading,
            has_more_older: out.has_more_older.0.unwrap_or(true),
            has_data: out.has_data,
        })
    }
}

// The payload kinds of an entry (CloudLogEntry.PayloadKind).
pub const CLOUD_PAYLOAD_TEXT: &str = "text";
pub const CLOUD_PAYLOAD_JSON: &str = "json";
pub const CLOUD_PAYLOAD_PROTO: &str = "proto";
pub const CLOUD_PAYLOAD_NONE: &str = "none";

/// CloudEntry mirrors CloudLogEntry's wire format. Seq is the session's stamp, which orders
/// entries: live ones rise from 1<<40 and older pages sit below. Timestamp and ReceiveTimestamp
/// are seconds since 1970. Message is the rendered payload and Raw the whole entry as pretty
/// JSON, falling back to Message when the wire omits it.
///
/// "" stands for a missing trace, spanId and httpRequestSummary. A missing or unknown severity
/// is DEFAULT and a missing or unknown payloadKind is text, as in the app.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CloudEntry {
    pub seq: u64,
    pub insert_id: String,
    pub timestamp: f64,
    pub receive_timestamp: Option<f64>,
    pub severity: i64,
    pub log_name: String,
    pub log_id: String,
    pub message: String,
    pub payload_kind: String,
    pub labels: BTreeMap<String, String>,
    pub resource_type: String,
    pub resource_labels: BTreeMap<String, String>,
    pub trace: String,
    pub span_id: String,
    pub http_request_summary: String,
    pub raw: String,
}

impl CloudEntry {
    /// time is the entry's timestamp.
    pub fn time(&self) -> GoTime {
        epoch_time(self.timestamp)
    }

    /// tag is CloudLogEntry.tag: the list's tag column, the value of the "tag" label.
    pub fn tag(&self) -> String {
        self.labels.get("tag").cloned().unwrap_or_default()
    }
}

/// GoFloat writes a float64 as json.Marshal does where it differs from serde_json: a whole
/// number has no ".0" (1791374400, not 1791374400.0).
struct GoFloat(f64);

impl Serialize for GoFloat {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let f = self.0;
        if f.is_finite() && f.fract() == 0.0 && f.abs() < 1e15 {
            return serializer.serialize_i64(f as i64);
        }
        serializer.serialize_f64(f)
    }
}

/// is_empty_map is omitempty for a map.
fn is_empty_map(m: &&BTreeMap<String, String>) -> bool {
    m.is_empty()
}

/// is_empty_str is omitempty for a string.
fn is_empty_str(s: &&str) -> bool {
    s.is_empty()
}

impl Serialize for CloudEntry {
    /// Go's MarshalJSON writes what CloudLogEntry.encode writes: the empty and the defaulted
    /// fields are left out, and raw only when it differs from the message.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            #[serde(rename = "seq")]
            seq: u64,
            #[serde(rename = "insertId", skip_serializing_if = "is_empty_str")]
            insert_id: &'a str,
            #[serde(rename = "timestamp")]
            timestamp: GoFloat,
            #[serde(rename = "receiveTimestamp", skip_serializing_if = "Option::is_none")]
            receive_timestamp: Option<GoFloat>,
            #[serde(rename = "severity")]
            severity: i64,
            #[serde(rename = "logName")]
            log_name: &'a str,
            #[serde(rename = "logId")]
            log_id: &'a str,
            #[serde(rename = "message")]
            message: &'a str,
            #[serde(rename = "payloadKind")]
            payload_kind: String,
            #[serde(rename = "labels", skip_serializing_if = "is_empty_map")]
            labels: &'a BTreeMap<String, String>,
            #[serde(rename = "resourceType", skip_serializing_if = "is_empty_str")]
            resource_type: &'a str,
            #[serde(rename = "resourceLabels", skip_serializing_if = "is_empty_map")]
            resource_labels: &'a BTreeMap<String, String>,
            #[serde(rename = "trace", skip_serializing_if = "is_empty_str")]
            trace: &'a str,
            #[serde(rename = "spanId", skip_serializing_if = "is_empty_str")]
            span_id: &'a str,
            #[serde(rename = "httpRequestSummary", skip_serializing_if = "is_empty_str")]
            http_request_summary: &'a str,
            #[serde(rename = "raw", skip_serializing_if = "is_empty_str")]
            raw: &'a str,
        }
        let mut wire = Wire {
            seq: self.seq,
            insert_id: &self.insert_id,
            timestamp: GoFloat(self.timestamp),
            receive_timestamp: self.receive_timestamp.map(GoFloat),
            severity: known_cloud_severity(self.severity),
            log_name: &self.log_name,
            log_id: &self.log_id,
            message: &self.message,
            payload_kind: known_payload_kind(&self.payload_kind),
            labels: &self.labels,
            resource_type: &self.resource_type,
            resource_labels: &self.resource_labels,
            trace: &self.trace,
            span_id: &self.span_id,
            http_request_summary: &self.http_request_summary,
            raw: "",
        };
        if self.raw != self.message {
            wire.raw = &self.raw;
        }
        wire.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CloudEntry {
    /// Go's UnmarshalJSON. Severity and payload kind are read leniently: a value this build
    /// doesn't know costs the field, not the entry.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Wire {
            #[serde(rename = "seq")]
            seq: Option<u64>,
            #[serde(rename = "insertId")]
            insert_id: String,
            #[serde(rename = "timestamp")]
            timestamp: f64,
            #[serde(rename = "receiveTimestamp")]
            receive_timestamp: Option<f64>,
            #[serde(rename = "severity")]
            severity: Option<Box<RawValue>>,
            #[serde(rename = "logName")]
            log_name: String,
            #[serde(rename = "logId")]
            log_id: String,
            #[serde(rename = "message")]
            message: String,
            #[serde(rename = "payloadKind")]
            payload_kind: Option<Box<RawValue>>,
            #[serde(rename = "labels")]
            labels: BTreeMap<String, String>,
            #[serde(rename = "resourceType")]
            resource_type: String,
            #[serde(rename = "resourceLabels")]
            resource_labels: BTreeMap<String, String>,
            #[serde(rename = "trace")]
            trace: String,
            #[serde(rename = "spanId")]
            span_id: String,
            #[serde(rename = "httpRequestSummary")]
            http_request_summary: String,
            #[serde(rename = "raw")]
            raw: Option<String>,
        }
        let raw = raw_text(deserializer)?;
        let wire: Wire = unmarshal(raw.get()).map_err(de_error)?;
        let Some(seq) = wire.seq else {
            return Err(crate::go_json::go_error("cloud entry without a seq"));
        };
        // Severity and payload kind are read leniently: a value this build doesn't know costs the
        // field, not the entry.
        let mut severity = 0.0;
        if let Some(s) = &wire.severity {
            severity = unmarshal::<f64>(s.get()).unwrap_or(0.0);
        }
        let mut kind = String::new();
        if let Some(k) = &wire.payload_kind {
            kind = unmarshal::<String>(k.get()).unwrap_or_default();
        }
        let raw = string_or(wire.raw.as_deref(), &wire.message);
        Ok(CloudEntry {
            seq,
            insert_id: wire.insert_id,
            timestamp: wire.timestamp,
            receive_timestamp: wire.receive_timestamp,
            severity: severity_from_number(severity),
            log_name: wire.log_name,
            log_id: wire.log_id,
            message: wire.message,
            payload_kind: known_payload_kind(&kind),
            labels: wire.labels,
            resource_type: wire.resource_type,
            resource_labels: wire.resource_labels,
            trace: wire.trace,
            span_id: wire.span_id,
            http_request_summary: wire.http_request_summary,
            raw,
        })
    }
}

/// known_payload_kind is the kind, or text for one this build doesn't know.
pub fn known_payload_kind(kind: &str) -> String {
    match kind {
        CLOUD_PAYLOAD_TEXT | CLOUD_PAYLOAD_JSON | CLOUD_PAYLOAD_PROTO | CLOUD_PAYLOAD_NONE => {
            kind.to_string()
        }
        _ => CLOUD_PAYLOAD_TEXT.to_string(),
    }
}

/// severity_from_number is the level a wire number names, DEFAULT when it names none.
pub fn severity_from_number(n: f64) -> i64 {
    if n != n.trunc() || n < 0.0 || n > 800.0 {
        return 0;
    }
    known_cloud_severity(n as i64)
}

/// CloudQueryTemplate mirrors CloudQueryTemplate: a saved query, or a raw filter when RawFilter
/// isn't "". A missing id is a new one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudQueryTemplate {
    pub id: String,
    pub name: String,
    pub query: CloudQuery,
    pub raw_filter: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudQueryTemplateWire {
    #[serde(rename = "id")]
    pub id: Option<String>,
    #[serde(rename = "name")]
    pub name: String,
    // A missing query is a new one (Go starts the wire value with new_cloud_query()).
    #[serde(rename = "query", default = "new_cloud_query")]
    pub query: CloudQuery,
    #[serde(rename = "rawFilter", skip_serializing_if = "String::is_empty")]
    pub raw_filter: String,
}

impl Serialize for CloudQueryTemplate {
    /// Go's MarshalJSON.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut id = self.id.clone();
        if id.is_empty() {
            id = new_uuid();
        }
        CloudQueryTemplateWire {
            id: Some(id),
            name: self.name.clone(),
            query: self.query.clone(),
            raw_filter: self.raw_filter.clone(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CloudQueryTemplate {
    /// Go's UnmarshalJSON.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = raw_text(deserializer)?;
        // A null leaves the wire value as Go starts it, with a new query.
        let wire = if json_is_null(raw.get()) {
            CloudQueryTemplateWire { query: new_cloud_query(), ..Default::default() }
        } else {
            unmarshal::<CloudQueryTemplateWire>(raw.get()).map_err(de_error)?
        };
        let id = wire_uuid(wire.id.as_deref()).map_err(de_error)?;
        Ok(CloudQueryTemplate { id, name: wire.name, query: wire.query, raw_filter: wire.raw_filter })
    }
}

/// CloudSqlTemplate mirrors CloudSqlTemplate: a saved SQL filter. The built-in templates have
/// no id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudSqlTemplate {
    pub id: String,
    pub name: String,
    pub sql: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudSqlTemplateWire {
    #[serde(rename = "id")]
    pub id: Option<String>,
    #[serde(rename = "name")]
    pub name: String,
    #[serde(rename = "sql")]
    pub sql: String,
}

impl Serialize for CloudSqlTemplate {
    /// Go's MarshalJSON.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut id = self.id.clone();
        if id.is_empty() {
            id = new_uuid();
        }
        CloudSqlTemplateWire { id: Some(id), name: self.name.clone(), sql: self.sql.clone() }
            .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CloudSqlTemplate {
    /// Go's UnmarshalJSON.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = raw_text(deserializer)?;
        let wire: CloudSqlTemplateWire = unmarshal(raw.get()).map_err(de_error)?;
        let id = wire_uuid(wire.id.as_deref()).map_err(de_error)?;
        Ok(CloudSqlTemplate { id, name: wire.name, sql: wire.sql })
    }
}

/// CloudState mirrors CloudState, what cloud.state returns and the cloud.state topic publishes.
/// BinaryPath is gcloud's path, "" when it wasn't found.
///
/// One project or template that doesn't decode is skipped, and an unreadable authState is
/// unknown, so a record from a newer build can't cost the rest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudState {
    pub binary_path: String,
    pub is_detecting: bool,
    pub auth_state: CloudAuthState,
    pub projects: Vec<CloudProject>,
    pub query_templates: Vec<CloudQueryTemplate>,
    pub sql_templates: Vec<CloudSqlTemplate>,
}

impl Serialize for CloudState {
    /// Go's MarshalJSON.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            #[serde(rename = "binaryPath", skip_serializing_if = "is_empty_str")]
            binary_path: &'a str,
            #[serde(rename = "isDetecting")]
            is_detecting: bool,
            #[serde(rename = "authState")]
            auth_state: &'a CloudAuthState,
            #[serde(rename = "projects")]
            projects: &'a [CloudProject],
            #[serde(rename = "queryTemplates")]
            query_templates: &'a [CloudQueryTemplate],
            #[serde(rename = "sqlTemplates")]
            sql_templates: &'a [CloudSqlTemplate],
        }
        Wire {
            binary_path: &self.binary_path,
            is_detecting: self.is_detecting,
            auth_state: &self.auth_state,
            projects: &self.projects,
            query_templates: &self.query_templates,
            sql_templates: &self.sql_templates,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CloudState {
    /// Go's UnmarshalJSON.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Wire {
            #[serde(rename = "binaryPath")]
            binary_path: String,
            #[serde(rename = "isDetecting")]
            is_detecting: bool,
            #[serde(rename = "authState")]
            auth_state: Option<Box<RawValue>>,
            #[serde(rename = "projects")]
            projects: Option<Box<RawValue>>,
            #[serde(rename = "queryTemplates")]
            query_templates: Option<Box<RawValue>>,
            #[serde(rename = "sqlTemplates")]
            sql_templates: Option<Box<RawValue>>,
        }
        let raw = raw_text(deserializer)?;
        let wire: Wire = unmarshal(raw.get()).map_err(de_error)?;
        let mut auth = CloudAuthState { state: CLOUD_AUTH_UNKNOWN.to_string(), ..Default::default() };
        if let Some(a) = &wire.auth_state {
            auth = unmarshal::<CloudAuthState>(a.get()).unwrap_or_else(|_| CloudAuthState {
                state: CLOUD_AUTH_UNKNOWN.to_string(),
                ..Default::default()
            });
        }
        let text = |r: &Option<Box<RawValue>>| r.as_ref().map(|r| r.get().to_string()).unwrap_or_default();
        Ok(CloudState {
            binary_path: wire.binary_path,
            is_detecting: wire.is_detecting,
            auth_state: auth,
            projects: decode_each::<CloudProject>(&text(&wire.projects)),
            query_templates: decode_each::<CloudQueryTemplate>(&text(&wire.query_templates)),
            sql_templates: decode_each::<CloudSqlTemplate>(&text(&wire.sql_templates)),
        })
    }
}

impl CloudState {
    /// project is the project with this id.
    pub fn project(&self, id: &str) -> Option<CloudProject> {
        self.projects.iter().find(|p| p.project_id == id).cloned()
    }
}

/// DbResultSet mirrors DBResultSet, what cloud.sessions.query returns. A None cell is SQL NULL.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DbResultSet {
    #[serde(rename = "columns", deserialize_with = "null_default")]
    pub columns: Vec<String>,
    #[serde(rename = "rows", deserialize_with = "null_default")]
    pub rows: Vec<Vec<Option<String>>>,
}

/// CloudSessionInfo mirrors CloudArea.SessionInfo, what cloud.sessions.open returns. Config and
/// State are the daemon's, which win over the caller's when the session already existed.
/// Existed is false when this open created the session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CloudSessionInfo {
    #[serde(rename = "id")]
    pub id: String,
    #[serde(rename = "config")]
    pub config: CloudStreamConfig,
    #[serde(rename = "state")]
    pub state: CloudStreamState,
    #[serde(rename = "existed")]
    pub existed: bool,
}

/// SessionInfoPlain is Go's `plain` copy of CloudSessionInfo, started from
/// new_cloud_stream_config("") and a state with HasMoreOlder true.
#[derive(Deserialize)]
#[serde(default)]
struct SessionInfoPlain {
    #[serde(rename = "id")]
    id: String,
    #[serde(rename = "config")]
    config: CloudStreamConfig,
    #[serde(rename = "state")]
    state: CloudStreamState,
    #[serde(rename = "existed")]
    existed: bool,
}

impl Default for SessionInfoPlain {
    fn default() -> Self {
        SessionInfoPlain {
            id: String::new(),
            config: new_cloud_stream_config(""),
            state: CloudStreamState { has_more_older: true, ..Default::default() },
            existed: false,
        }
    }
}

impl<'de> Deserialize<'de> for CloudSessionInfo {
    /// Go's UnmarshalJSON: the keys present over new_cloud_stream_config("") and a state with
    /// HasMoreOlder true.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = raw_text(deserializer)?;
        let out: SessionInfoPlain = unmarshal(raw.get()).map_err(de_error)?;
        Ok(CloudSessionInfo { id: out.id, config: out.config, state: out.state, existed: out.existed })
    }
}

/// null_default decodes a slice or a map field, which Go resets to nil on a JSON null: null (and,
/// with the struct's serde(default), a missing key) is T's default. go_json already resets a
/// slice and a map at a null, also when a key repeats, and it still checks the values before
/// that null, as Go decodes them. Through an Option it would skip them.
fn null_default<'de, D: Deserializer<'de>, T: Deserialize<'de> + Default>(
    deserializer: D,
) -> Result<T, D::Error> {
    T::deserialize(deserializer)
}

/// some_value decodes an Option field that Go holds as a plain value: Some of the value, with a
/// null decoded as go_json decodes it for T (the zero value, and the last value that is not null
/// when a key repeats). Serializing still skips a None.
fn some_value<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

/// The newtype name KeepOnNull decodes through. go_json gives a newtype the scalar rules: a null
/// is the zero value (here None), and a repeated key takes the last value that is not null.
const KEEP_ON_NULL_TOKEN: &str = "KeepOnNull";

/// KeepOnNull is a field that json.Unmarshal leaves as it was on a null: None when the key is
/// missing or every occurrence of it is null, else Some of the last value that is not null. The
/// caller puts its own default in place of None. An Option would restart at a null.
#[derive(Default)]
struct KeepOnNull<T>(Option<T>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for KeepOnNull<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct KeepVisitor<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for KeepVisitor<T> {
            type Value = KeepOnNull<T>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a value or null")
            }
            fn visit_newtype_struct<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
                Option::<T>::deserialize(d).map(KeepOnNull)
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(KeepOnNull(None))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(KeepOnNull(None))
            }
        }
        deserializer.deserialize_newtype_struct(KEEP_ON_NULL_TOKEN, KeepVisitor(std::marker::PhantomData))
    }
}

/// raw_text reads a value's JSON text as it was sent, a null included: what Go hands an
/// UnmarshalJSON method.
fn raw_text<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Box<RawValue>, D::Error> {
    Box::<RawValue>::deserialize(deserializer)
}

/// de_error turns an error of the Go logic into the deserializer's error. An error that is not
/// serde_json's own is the Go text, which json.Unmarshal returns without a position.
fn de_error<E: serde::de::Error>(err: AnyError) -> E {
    if err.downcast_ref::<serde_json::Error>().is_some() {
        return E::custom(err);
    }
    crate::go_json::go_error(err.to_string())
}
