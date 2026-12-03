//! Port of overrides.go.
//!
//! The override rule model and its wire format (Sources/Core/Overrides/OverrideRule.swift), as
//! overrides.state publishes it and overrides.save takes it.
//!
//! Decoding follows the Swift decoders: only a rule's id is required, a missing or null key
//! takes the Swift default, and an unknown action or body kind falls back to respond or none.
//! Encoding writes every key the app writes, so a rule this client only partly shows (mapRemote,
//! removeHeaders, scope, file bodies) goes back to the daemon as it came.

use std::collections::HashMap;
use std::sync::LazyLock;

use serde::de::{DeserializeOwned, Error as _};
use serde::ser::{SerializeMap, SerializeStruct};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;

use crate::*;

/// BodyRef mirrors OverrideBodyRef: where a rule's payload lives. kind is "none", "inline"
/// (text), "blob" (filename, under bodies/ in the override directory) or "file" (path, watch).
/// The zero value is none.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct BodyRef {
    pub kind: String,
    pub text: String,
    pub filename: String,
    pub path: String,
    pub watch: bool,
}

/// INLINE_BODY_LIMIT is OverrideBodyRef.inlineLimit: above this a new body is written as a blob.
pub const INLINE_BODY_LIMIT: i64 = 4096;

/// Go's bodyRef.MarshalJSON.
impl Serialize for BodyRef {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.kind.as_str() {
            "inline" => {
                let mut st = serializer.serialize_struct("bodyRef", 2)?;
                st.serialize_field("kind", "inline")?;
                st.serialize_field("text", &self.text)?;
                st.end()
            }
            "blob" => {
                let mut st = serializer.serialize_struct("bodyRef", 2)?;
                st.serialize_field("kind", "blob")?;
                st.serialize_field("filename", &self.filename)?;
                st.end()
            }
            "file" => {
                let mut st = serializer.serialize_struct("bodyRef", 3)?;
                st.serialize_field("kind", "file")?;
                st.serialize_field("path", &self.path)?;
                st.serialize_field("watch", &self.watch)?;
                st.end()
            }
            _ => {
                let mut st = serializer.serialize_struct("bodyRef", 1)?;
                st.serialize_field("kind", "none")?;
                st.end()
            }
        }
    }
}

/// Go's bodyRef.UnmarshalJSON.
impl<'de> Deserialize<'de> for BodyRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        decode_body_ref(raw.get()).map_err(D::Error::custom)
    }
}

/// RespondSpec mirrors OverrideResponseSpec: a response Jaca makes up.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct RespondSpec {
    pub status_code: i64,
    pub headers: Vec<HeaderPair>,
    pub body: BodyRef,
}

/// default_respond_spec is OverrideResponseSpec(): 200, JSON content type, no body.
pub fn default_respond_spec() -> RespondSpec {
    RespondSpec {
        status_code: 200,
        headers: vec![HeaderPair { name: "Content-Type".to_string(), value: "application/json".to_string() }],
        body: BodyRef { kind: "none".to_string(), ..BodyRef::default() },
    }
}

/// Go's respondSpec.MarshalJSON.
impl Serialize for RespondSpec {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut st = serializer.serialize_struct("respondSpec", 3)?;
        st.serialize_field("statusCode", &self.status_code)?;
        st.serialize_field("headers", &empty_if_nil(&self.headers))?;
        st.serialize_field("body", &self.body)?;
        st.end()
    }
}

/// Go's respondSpec.UnmarshalJSON.
impl<'de> Deserialize<'de> for RespondSpec {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        decode_respond_spec(raw.get()).map_err(D::Error::custom)
    }
}

/// ResponseEdit mirrors ResponseEdit: a rewrite of the origin's real response. A None
/// status_code or body keeps the origin's. header_mode is "merge" or "replace".
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct ResponseEdit {
    pub status_code: Option<i64>,
    pub header_mode: String,
    pub headers: Vec<HeaderPair>,
    pub remove_headers: Vec<String>,
    pub body: Option<BodyRef>,
}

/// Go's responseEdit.MarshalJSON.
impl Serialize for ResponseEdit {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut mode = self.header_mode.as_str();
        if mode.is_empty() {
            mode = "merge";
        }
        let mut st = serializer.serialize_struct("responseEdit", 5)?;
        if let Some(code) = &self.status_code {
            st.serialize_field("statusCode", code)?;
        }
        st.serialize_field("headerMode", mode)?;
        st.serialize_field("headers", &empty_if_nil(&self.headers))?;
        st.serialize_field("removeHeaders", &empty_if_nil(&self.remove_headers))?;
        if let Some(body) = &self.body {
            st.serialize_field("body", body)?;
        }
        st.end()
    }
}

/// Go's responseEdit.UnmarshalJSON.
impl<'de> Deserialize<'de> for ResponseEdit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        decode_response_edit(raw.get()).map_err(D::Error::custom)
    }
}

/// RuleAction mirrors OverrideActionSpec: what a rule does when it matches. kind is "respond"
/// (respond), "editResponse" (edit) or "mapRemote" (map_remote, a URL). Only the field for kind
/// means anything. The zero value encodes as respond.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct RuleAction {
    pub kind: String,
    pub respond: RespondSpec,
    pub edit: ResponseEdit,
    pub map_remote: String,
}

/// Go's ruleAction.MarshalJSON.
impl Serialize for RuleAction {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.kind.as_str() {
            "editResponse" => {
                let mut st = serializer.serialize_struct("ruleAction", 2)?;
                st.serialize_field("kind", "editResponse")?;
                st.serialize_field("editResponse", &self.edit)?;
                st.end()
            }
            "mapRemote" => {
                let mut st = serializer.serialize_struct("ruleAction", 2)?;
                st.serialize_field("kind", "mapRemote")?;
                st.serialize_field("mapRemote", &self.map_remote)?;
                st.end()
            }
            _ => {
                let mut st = serializer.serialize_struct("ruleAction", 2)?;
                st.serialize_field("kind", "respond")?;
                st.serialize_field("respond", &self.respond)?;
                st.end()
            }
        }
    }
}

/// Go's ruleAction.UnmarshalJSON.
impl<'de> Deserialize<'de> for RuleAction {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        decode_rule_action(raw.get()).map_err(D::Error::custom)
    }
}

// Capabilities are InterceptCapabilities' bits: what a capture can do with a matching rule.
// NetState.intercept_capabilities carries them.

/// answer without contacting the origin
pub const CAP_SHORT_CIRCUIT: i64 = 1 << 0;
/// fetch the real response and rewrite it
pub const CAP_EDIT_RESPONSE: i64 = 1 << 1;
/// hold a response back
pub const CAP_DELAY: i64 = 1 << 2;
/// sees request and response bodies
pub const CAP_BODIES: i64 = 1 << 3;
/// repoint a request at another origin
pub const CAP_MAP_REMOTE: i64 = 1 << 4;
/// pause an exchange for editing
pub const CAP_SUSPEND: i64 = 1 << 5;

pub const CAP_DESKTOP_TERMINATED: i64 = CAP_SHORT_CIRCUIT | CAP_EDIT_RESPONSE | CAP_DELAY | CAP_BODIES;

impl RuleAction {
    /// required_capabilities is OverrideActionSpec.requiredCapabilities.
    pub fn required_capabilities(&self) -> i64 {
        match self.kind.as_str() {
            "editResponse" => CAP_EDIT_RESPONSE | CAP_BODIES,
            "mapRemote" => CAP_MAP_REMOTE,
            _ => CAP_SHORT_CIRCUIT,
        }
    }

    /// body is the body the action serves, None when it has none to load (an edit that keeps the
    /// origin's body, or mapRemote).
    pub fn body(&self) -> Option<&BodyRef> {
        match self.kind.as_str() {
            "editResponse" => self.edit.body.as_ref(),
            "mapRemote" => None,
            _ => Some(&self.respond.body),
        }
    }
}

/// RuleMatcher mirrors OverrideMatcher. kind is "glob" or "regex"; "" reads as glob. methods is
/// a set, empty meaning any method.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct RuleMatcher {
    pub pattern: String,
    pub kind: String,
    pub methods: Vec<String>,
}

/// Go's ruleMatcher.MarshalJSON.
impl Serialize for RuleMatcher {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut kind = self.kind.as_str();
        if kind.is_empty() {
            kind = "glob";
        }
        let mut st = serializer.serialize_struct("ruleMatcher", 3)?;
        st.serialize_field("pattern", &self.pattern)?;
        st.serialize_field("kind", kind)?;
        st.serialize_field("methods", &empty_if_nil(&self.methods))?;
        st.end()
    }
}

/// Go's ruleMatcher.UnmarshalJSON.
impl<'de> Deserialize<'de> for RuleMatcher {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        decode_rule_matcher(raw.get()).map_err(D::Error::custom)
    }
}

/// RuleScope mirrors OverrideScope: the devices and apps a rule applies to. Both are sets, and
/// an empty one means any.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct RuleScope {
    pub device_ids: Vec<String>,
    pub app_ids: Vec<String>,
}

/// Go's ruleScope.MarshalJSON.
impl Serialize for RuleScope {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut st = serializer.serialize_struct("ruleScope", 2)?;
        st.serialize_field("deviceIDs", &empty_if_nil(&self.device_ids))?;
        st.serialize_field("appIDs", &empty_if_nil(&self.app_ids))?;
        st.end()
    }
}

/// Go decodes a ruleScope with its default decoder: the untagged fields DeviceIDs and AppIDs
/// take "deviceIDs" and "appIDs" (encoding/json matches keys without case), and a null list is
/// empty.
impl<'de> Deserialize<'de> for RuleScope {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        let mut scope = OvrScope::default();
        scope.merge(raw.get()).map_err(D::Error::custom)?;
        Ok(scope.into_scope())
    }
}

impl RuleScope {
    /// matches is OverrideScope.matches. An empty device_id or app_id is an unknown one, which
    /// only an unscoped rule accepts.
    pub fn matches(&self, device_id: &str, app_id: &str) -> bool {
        if !self.device_ids.is_empty()
            && (device_id.is_empty() || !contains_string(&self.device_ids, device_id))
        {
            return false;
        }
        if !self.app_ids.is_empty() && (app_id.is_empty() || !contains_string(&self.app_ids, app_id)) {
            return false;
        }
        true
    }
}

/// OverrideRule mirrors OverrideRule. id is an uppercase UUID. created_at is the ISO-8601 text
/// the daemon sent, kept as text so saving a rule doesn't change it. routed_hosts is a set: the
/// only hosts the rule sends through the Mac. group_id is the uppercase UUID of the group the
/// rule is in, "" for none; it goes back on save, so editing a rule keeps it in its group.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct OverrideRule {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub matcher: RuleMatcher,
    pub scope: RuleScope,
    pub action: RuleAction,
    pub delay_millis: i64,
    pub created_at: String,
    /// wire: divertHosts
    pub routed_hosts: Vec<String>,
    pub group_id: String,
}

/// new_override_rule is OverrideRule(): a new id, enabled, an empty glob, a 200 JSON response
/// with no body, created now.
pub fn new_override_rule() -> OverrideRule {
    OverrideRule {
        id: new_uuid(),
        enabled: true,
        matcher: RuleMatcher { kind: "glob".to_string(), ..RuleMatcher::default() },
        action: RuleAction {
            kind: "respond".to_string(),
            respond: default_respond_spec(),
            ..RuleAction::default()
        },
        created_at: wire_date(go_now()),
        ..OverrideRule::default()
    }
}

impl OverrideRule {
    /// display_name is what a rule is called when the user hasn't named it.
    pub fn display_name(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        if self.matcher.pattern.is_empty() {
            return "Untitled override".to_string();
        }
        self.matcher.pattern.clone()
    }
}

/// Go's overrideRule.MarshalJSON.
impl Serialize for OverrideRule {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut created = self.created_at.clone();
        if created.is_empty() {
            created = wire_date(go_now());
        }
        let mut st = serializer.serialize_struct("overrideRule", 10)?;
        st.serialize_field("id", &self.id)?;
        st.serialize_field("name", &self.name)?;
        st.serialize_field("enabled", &self.enabled)?;
        st.serialize_field("matcher", &self.matcher)?;
        st.serialize_field("scope", &self.scope)?;
        st.serialize_field("action", &self.action)?;
        st.serialize_field("delayMillis", &self.delay_millis)?;
        st.serialize_field("createdAt", &created)?;
        st.serialize_field("divertHosts", &empty_if_nil(&self.routed_hosts))?;
        if !self.group_id.is_empty() {
            st.serialize_field("groupID", &self.group_id)?;
        }
        st.end()
    }
}

/// Go's overrideRule.UnmarshalJSON.
impl<'de> Deserialize<'de> for OverrideRule {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        decode_override_rule(raw.get()).map_err(D::Error::custom)
    }
}

/// OverrideGroup mirrors OverrideGroup: a folder of rules and other groups, with a switch over
/// all of them. id is an uppercase UUID; created_at is kept as the daemon's text, as a rule's
/// is. parent_id is the uppercase UUID of the group it is in, "" at the top level. It goes back
/// on save so the struct round-trips, but the daemon keeps the parent of a group that already
/// exists.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct OverrideGroup {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub created_at: String,
    pub parent_id: String,
}

/// new_override_group is a new group: a new id, enabled, created now.
pub fn new_override_group(name: &str) -> OverrideGroup {
    OverrideGroup {
        id: new_uuid(),
        name: name.to_string(),
        enabled: true,
        created_at: wire_date(go_now()),
        parent_id: String::new(),
    }
}

impl OverrideGroup {
    /// display_name is what a group is called when the user hasn't named it.
    pub fn display_name(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        "Untitled group".to_string()
    }
}

/// Go's overrideGroup.MarshalJSON.
impl Serialize for OverrideGroup {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut created = self.created_at.clone();
        if created.is_empty() {
            created = wire_date(go_now());
        }
        let mut st = serializer.serialize_struct("overrideGroup", 5)?;
        st.serialize_field("id", &self.id)?;
        st.serialize_field("name", &self.name)?;
        st.serialize_field("enabled", &self.enabled)?;
        st.serialize_field("createdAt", &created)?;
        if !self.parent_id.is_empty() {
            st.serialize_field("parentID", &self.parent_id)?;
        }
        st.end()
    }
}

/// Go's overrideGroup.UnmarshalJSON. It requires only the id, as the rule's does.
impl<'de> Deserialize<'de> for OverrideGroup {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        decode_override_group(raw.get()).map_err(D::Error::custom)
    }
}

/// wire_date formats a time as DaemonDates does: ISO-8601 in UTC with milliseconds.
pub fn wire_date(t: GoTime) -> String {
    go_time::format(&t.with_timezone(&chrono::Utc).fixed_offset(), "2006-01-02T15:04:05.000Z")
}

/// decode_wire_date reads a rule's createdAt from its raw JSON text ("" when the key is
/// missing). The date is cosmetic and must not cost a rule, so text is kept as it is, a number
/// is seconds since 1970 (the daemon's other accepted form), and anything else is now.
pub fn decode_wire_date(raw: &str) -> String {
    if let Ok(text) = unmarshal::<String>(raw)
        && !text.is_empty()
    {
        return text;
    }
    if !raw.is_empty()
        && raw != "null"
        && let Ok(seconds) = unmarshal::<f64>(raw)
    {
        return wire_date(go_time::unix(0, (seconds * 1e9) as i64));
    }
    wire_date(go_now())
}

/// ArmingState mirrors InterceptArmingState's wire format (InterceptWire.swift): what a capture
/// reports about its armed transport. state is "idle", "waitingForAgent", "agentTooOld",
/// "waitingForApp" (app_id), "detached" (app_id), "active" (port, hosts) or "failed" (message).
/// An unknown state from a newer build, and the zero value, read as idle.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct ArmingState {
    pub state: String,
    pub app_id: String,
    pub port: i64,
    pub hosts: Vec<String>,
    pub message: String,
}

pub static IDLE_ARMING: LazyLock<ArmingState> =
    LazyLock::new(|| ArmingState { state: "idle".to_string(), ..ArmingState::default() });

/// Go's armingState.MarshalJSON.
impl Serialize for ArmingState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let a = self.normalized();
        // Go encodes a map: the keys go out sorted.
        let mut m = serializer.serialize_map(None)?;
        match a.state.as_str() {
            "waitingForApp" | "detached" => {
                m.serialize_entry("appID", &a.app_id)?;
            }
            "active" => {
                let mut hosts = a.hosts.clone();
                hosts.sort();
                m.serialize_entry("hosts", &hosts)?;
                m.serialize_entry("port", &a.port)?;
            }
            "failed" => {
                m.serialize_entry("message", &a.message)?;
            }
            _ => {}
        }
        m.serialize_entry("state", &a.state)?;
        m.end()
    }
}

/// Go's armingState.UnmarshalJSON. It never fails: a state this client can't read is idle,
/// "nothing armed here".
impl<'de> Deserialize<'de> for ArmingState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let Ok(raw) = Box::<RawValue>::deserialize(deserializer) else {
            return Ok(IDLE_ARMING.clone());
        };
        let read = || -> Res<ArmingState> {
            let f = OvrFields::parse(raw.get())?;
            let (state, app_id) = (f.opt::<String>("State")?, f.opt::<String>("AppID")?);
            let (port, hosts) = (f.opt::<i64>("Port")?, f.slice::<String>("Hosts")?);
            let message = f.opt::<String>("Message")?;
            Ok(ArmingState {
                state: string_or(state.as_deref(), ""),
                app_id: string_or(app_id.as_deref(), ""),
                port: port.unwrap_or_default(),
                hosts: hosts.unwrap_or_default(),
                message: string_or(message.as_deref(), ""),
            })
        };
        Ok(match read() {
            Ok(read) => read.normalized(),
            Err(_) => IDLE_ARMING.clone(),
        })
    }
}

impl ArmingState {
    /// normalized keeps only the fields the state carries, so two readings of one state compare
    /// equal.
    pub fn normalized(&self) -> ArmingState {
        match self.state.as_str() {
            "waitingForAgent" | "agentTooOld" => {
                ArmingState { state: self.state.clone(), ..ArmingState::default() }
            }
            "waitingForApp" | "detached" => ArmingState {
                state: self.state.clone(),
                app_id: self.app_id.clone(),
                ..ArmingState::default()
            },
            "active" => ArmingState {
                state: self.state.clone(),
                port: self.port,
                hosts: self.hosts.clone(),
                ..ArmingState::default()
            },
            "failed" => ArmingState {
                state: self.state.clone(),
                message: self.message.clone(),
                ..ArmingState::default()
            },
            _ => IDLE_ARMING.clone(),
        }
    }

    /// blocked_message is InterceptArmingState.blockedMessage: the one sentence for each state
    /// where overrides are armed but doing nothing. "" for idle and active, which block nothing.
    /// A failed state says whatever the transport reported.
    pub fn blocked_message(&self) -> String {
        match self.state.as_str() {
            "failed" => self.message.clone(),
            "agentTooOld" => "This app has an older Jaca agent — rebuild it and restart capture.".to_string(),
            "waitingForAgent" => "Arming — waiting for the agent to load in the app.".to_string(),
            "waitingForApp" => format!("Open {} to resume capturing.", self.app_id),
            "detached" => {
                format!("{} is running without the Jaca agent — relaunch it to resume.", self.app_id)
            }
            _ => String::new(),
        }
    }
}

/// InterceptTarget mirrors InterceptTarget: one app on one device.
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct InterceptTarget {
    #[serde(rename = "deviceID")]
    pub device_id: String,
    #[serde(rename = "package")]
    pub package: String,
}

/// OverrideArming is one entry of OverridesState.armings.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct OverrideArming {
    pub target: InterceptTarget,
    pub state: ArmingState,
}

/// OverridesState mirrors OverridesState, the value on overrides.state. hit_counts and
/// last_hit_at are keyed by rule id; last_hit_at holds the daemon's ISO-8601 text. groups are in
/// display order: a group, then the groups inside it, each subtree in sibling order. rules
/// arrive in precedence order: for each group, the rules of the groups inside it first, then its
/// own; the ungrouped rules last.
/// has_groups is whether the daemon sent groups at all: one from before groups sends none, and
/// the pane then offers no group actions.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct OverridesState {
    pub rules: Vec<OverrideRule>,
    pub groups: Vec<OverrideGroup>,
    pub has_groups: bool,
    pub master_enabled: bool,
    pub hit_counts: HashMap<String, i64>,
    pub last_hit_at: HashMap<String, String>,
    pub armings: Vec<OverrideArming>,
    pub last_activity: String,
    pub reclaimed_tunnel_count: i64,
}

/// Go's overridesState.UnmarshalJSON. It is as tolerant as OverridesState's decoder: a rule or
/// arming that doesn't decode is skipped without losing the others, and any other field that is
/// missing or malformed takes its default (the master switch defaults to on).
impl<'de> Deserialize<'de> for OverridesState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        decode_overrides_state(raw.get()).map_err(D::Error::custom)
    }
}

/// Go's overridesState.MarshalJSON. Map keys go out sorted, as json.Marshal writes them.
impl Serialize for OverridesState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let armings: Vec<OvrArmingOut> =
            self.armings.iter().map(|a| OvrArmingOut { target: &a.target, state: &a.state }).collect();
        let counts: std::collections::BTreeMap<&String, &i64> = self.hit_counts.iter().collect();
        let hits: std::collections::BTreeMap<&String, &String> = self.last_hit_at.iter().collect();
        let mut st = serializer.serialize_struct("overridesState", 8)?;
        st.serialize_field("rules", &empty_if_nil(&self.rules))?;
        // A state with no groups key (from an old daemon) encodes without one.
        if self.has_groups || !self.groups.is_empty() {
            st.serialize_field("groups", &empty_if_nil(&self.groups))?;
        }
        st.serialize_field("masterEnabled", &self.master_enabled)?;
        st.serialize_field("hitCounts", &counts)?;
        st.serialize_field("lastHitAt", &hits)?;
        st.serialize_field("armings", &armings)?;
        if !self.last_activity.is_empty() {
            st.serialize_field("lastActivity", &self.last_activity)?;
        }
        st.serialize_field("reclaimedTunnelCount", &self.reclaimed_tunnel_count)?;
        st.end()
    }
}

impl OverridesState {
    /// group is the listed group with this id.
    pub fn group(&self, id: &str) -> Option<OverrideGroup> {
        if !id.is_empty() {
            for g in &self.groups {
                if g.id == id {
                    return Some(g.clone());
                }
            }
        }
        None
    }

    /// group_of is the id of the group a rule is in, "" when it is in none. A group_id that names
    /// no listed group (or a daemon that sends no groups) leaves the rule ungrouped.
    pub fn group_of(&self, r: &OverrideRule) -> String {
        if self.group(&r.group_id).is_some() {
            return r.group_id.clone();
        }
        String::new()
    }

    /// group_parents maps each listed group's id to the id of the group it is in, "" for the top
    /// level. A parent that is not listed is the top level. So is the parent of a group whose
    /// chain of parents leads back to itself, so the groups always form a tree and no walk up it
    /// can loop.
    pub fn group_parents(&self) -> HashMap<String, String> {
        let mut raw: HashMap<String, String> = HashMap::with_capacity(self.groups.len());
        for g in &self.groups {
            raw.insert(g.id.clone(), g.parent_id.clone());
        }
        let mut out: HashMap<String, String> = HashMap::with_capacity(raw.len());
        for (id, parent) in &raw {
            out.insert(id.clone(), String::new());
            if !raw.contains_key(parent) {
                continue;
            }
            // Walk up until the chain ends, comes back to this group (a cycle it is in), or comes
            // back to a group seen before (a cycle above it, which doesn't stop it from being a
            // child).
            let mut seen: HashMap<&str, bool> = HashMap::new();
            let mut cycle = false;
            let mut at = parent.as_str();
            while !at.is_empty() {
                if at == id {
                    cycle = true;
                    break;
                }
                if seen.contains_key(at) {
                    break;
                }
                seen.insert(at, true);
                let Some(next) = raw.get(at) else {
                    break;
                };
                at = next;
            }
            if !cycle {
                out.insert(id.clone(), parent.clone());
            }
        }
        out
    }

    /// parent_of is the id of the group a group is in, "" at the top level or for a group not
    /// listed.
    pub fn parent_of(&self, id: &str) -> String {
        self.group_parents().get(id).cloned().unwrap_or_default()
    }

    /// child_groups is the groups directly inside a group, in sibling order; "" gives the
    /// top-level groups.
    pub fn child_groups(&self, parent: &str) -> Vec<OverrideGroup> {
        let parents = self.group_parents();
        let mut out = Vec::new();
        for g in &self.groups {
            if parents.get(&g.id).map_or("", String::as_str) == parent {
                out.push(g.clone());
            }
        }
        out
    }

    /// group_chain is the ids of a group and the groups it is in, from the top level down to it.
    /// It is empty for a group not listed.
    pub fn group_chain(&self, id: &str) -> Vec<String> {
        if self.group(id).is_none() {
            return Vec::new();
        }
        let parents = self.group_parents();
        let mut chain = vec![id.to_string()];
        // group_parents makes a tree, so this ends; the bound is a second guard.
        let mut at = parents.get(id).cloned().unwrap_or_default();
        while !at.is_empty() && chain.len() <= self.groups.len() {
            chain.insert(0, at.clone());
            at = parents.get(&at).cloned().unwrap_or_default();
        }
        chain
    }

    /// group_path is the names of a group and the groups it is in, from the top level down,
    /// joined with " / ".
    pub fn group_path(&self, id: &str) -> String {
        let mut names = Vec::new();
        for at in self.group_chain(id) {
            let g = self.group(&at).unwrap_or_default();
            names.push(g.display_name());
        }
        names.join(" / ")
    }

    /// descendants is the ids of every group inside a group, at any depth.
    pub fn descendants(&self, id: &str) -> HashMap<String, bool> {
        let parents = self.group_parents();
        let mut children: HashMap<String, Vec<String>> = HashMap::new();
        for g in &self.groups {
            let p = parents.get(&g.id).cloned().unwrap_or_default();
            if !p.is_empty() {
                children.entry(p).or_default().push(g.id.clone());
            }
        }
        let mut out = HashMap::new();
        let mut queue: std::collections::VecDeque<String> =
            children.get(id).cloned().unwrap_or_default().into_iter().collect();
        while let Some(at) = queue.pop_front() {
            if at == id || out.contains_key(&at) {
                continue;
            }
            out.insert(at.clone(), true);
            queue.extend(children.get(&at).cloned().unwrap_or_default());
        }
        out
    }

    /// group_on is whether a group and every group it is in are switched on. A group not listed
    /// is on.
    pub fn group_on(&self, id: &str) -> bool {
        for at in self.group_chain(id) {
            if !self.group(&at).unwrap_or_default().enabled {
                return false;
            }
        }
        true
    }

    /// rule_on is whether a rule is switched on: its own switch, its group's, and the switch of
    /// every group its group is in. The master switch is left to the caller, which often reports
    /// it apart.
    pub fn rule_on(&self, r: &OverrideRule) -> bool {
        r.enabled && self.group_on(&r.group_id)
    }

    /// rule_applies is whether a rule takes part in matching: the master switch, its own switch
    /// and the switches of its group and the groups above it are all on.
    pub fn rule_applies(&self, r: &OverrideRule) -> bool {
        self.master_enabled && self.rule_on(r)
    }

    /// active_rules is the rules that are switched on (rule_on), in precedence order.
    pub fn active_rules(&self) -> Vec<OverrideRule> {
        let mut out = Vec::new();
        for r in &self.rules {
            if self.rule_on(r) {
                out.push(r.clone());
            }
        }
        out
    }

    /// group_rule_count is how many rules are directly in a group, not counting the groups
    /// inside it.
    pub fn group_rule_count(&self, id: &str) -> i64 {
        let mut n = 0;
        for r in &self.rules {
            if self.group_of(r) == id {
                n += 1;
            }
        }
        n
    }

    /// arming is what the transport for one app on one device last reported, idle when it
    /// reported nothing.
    pub fn arming(&self, device_id: &str, pkg: &str) -> ArmingState {
        for a in &self.armings {
            if a.target.device_id == device_id && a.target.package == pkg {
                return a.state.normalized();
            }
        }
        IDLE_ARMING.clone()
    }
}

/// decode_each decodes a JSON array element by element, skipping the ones that don't decode, so
/// one bad record can't cost the rest. Anything that isn't an array is empty. raw is the JSON
/// text (Go's json.RawMessage); "" is a missing value.
pub fn decode_each<T: DeserializeOwned + Default>(raw: &str) -> Vec<T> {
    if raw.is_empty() {
        return Vec::new();
    }
    let Ok(elements) = unmarshal::<Vec<Box<RawValue>>>(raw) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(elements.len());
    for element in elements {
        // Decoded as a one-element array, so a null reaches T as json.Unmarshal hands it over:
        // a type with its own decoder sees the null, a plain struct stays at its zero value.
        if let Ok(mut value) = unmarshal::<Vec<T>>(&format!("[{}]", element.get()))
            && let Some(value) = value.pop()
        {
            out.push(value);
        }
    }
    out
}

pub fn string_or(s: Option<&str>, fallback: &str) -> String {
    match s {
        None => fallback.to_string(),
        Some(s) => s.to_string(),
    }
}

/// empty_if_nil makes a nil slice encode as [] and not null, as the app's arrays and sets do. A
/// Vec always encodes as [], so this is a copy.
pub fn empty_if_nil<T: Clone>(s: &[T]) -> Vec<T> {
    s.to_vec()
}

pub fn contains_string<S: AsRef<str>>(list: &[S], s: &str) -> bool {
    for item in list {
        if item.as_ref() == s {
            return true;
        }
    }
    false
}

/// Transport is the capture transport a rule runs on (InterceptTransportID). jacad captures
/// with the two agents and with Jaca's proxy; companion metadata exists so every sentence keeps
/// the arm the app has. An unknown value reads as the proxy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Transport(pub &'static str);

pub const TRANSPORT_ANDROID_AGENT: Transport = Transport("androidAgent");
pub const TRANSPORT_IOS_SIMULATOR_AGENT: Transport = Transport("iosSimulatorAgent");
pub const TRANSPORT_MITM_PROXY: Transport = Transport("mitmProxy");
pub const TRANSPORT_COMPANION_METADATA: Transport = Transport("companionMetadata");

/// transport_for is HTTPDebuggingSources.transport: the interception point of a capture source
/// on a platform. The device proxy and This Mac's Chrome go through Jaca's proxy, and the
/// companion app sends flow metadata. The agent, or no source chosen yet, is the agent transport
/// of the platform, and the proxy for a platform with no agent (a physical iOS device).
pub fn transport_for(platform: &str, source_id: &str) -> Transport {
    match source_id {
        SOURCE_MITM | SOURCE_BROWSER => return TRANSPORT_MITM_PROXY,
        SOURCE_COMPANION => return TRANSPORT_COMPANION_METADATA,
        _ => {}
    }
    match platform {
        "android" => TRANSPORT_ANDROID_AGENT,
        "iosSimulator" => TRANSPORT_IOS_SIMULATOR_AGENT,
        _ => TRANSPORT_MITM_PROXY,
    }
}

impl Transport {
    /// label is InterceptTransportID.label, the short name the skip messages use.
    pub fn label(&self) -> String {
        match *self {
            TRANSPORT_ANDROID_AGENT => "in-process agent",
            TRANSPORT_IOS_SIMULATOR_AGENT => "iOS Simulator agent",
            TRANSPORT_COMPANION_METADATA => "companion flow metadata",
            _ => "HTTPS decryption",
        }
        .to_string()
    }

    // The copy below is InterceptTransportCopy.swift, word for word: each sentence is only true
    // for one interception point, so it is keyed by transport.

    /// routing_scope_help says what is routed and what removes the routing.
    pub fn routing_scope_help(&self) -> String {
        match *self {
            TRANSPORT_ANDROID_AGENT => {
                "Only these hosts leave the device's own network. Everything else is untouched. \
                 The adb reverse tunnel is removed when this tab stops, and the agent disarms \
                 itself if Jaca goes away."
            }
            TRANSPORT_IOS_SIMULATOR_AGENT => {
                "Only these hosts are diverted to Jaca. Everything else the app requests goes \
                 straight out, untouched. The agent disarms itself if Jaca goes away."
            }
            TRANSPORT_COMPANION_METADATA => {
                "The companion app reports flow metadata only — there is nothing here to divert."
            }
            _ => "While this tab is capturing, the device sends everything through Jaca's proxy.",
        }
        .to_string()
    }

    /// port_label says how the device reaches the override server.
    pub fn port_label(&self, port: i64) -> String {
        match *self {
            TRANSPORT_ANDROID_AGENT => format!("via adb reverse :{port}"),
            TRANSPORT_COMPANION_METADATA => format!("port {port}"),
            _ => format!("127.0.0.1:{port}"),
        }
    }

    /// origin_explainer is the caution under "Send and override". "" on the Simulator, where the
    /// Mac is the app's network.
    pub fn origin_explainer(&self) -> String {
        match *self {
            TRANSPORT_IOS_SIMULATOR_AGENT | TRANSPORT_COMPANION_METADATA => String::new(),
            _ => "Jaca fetches this URL from your Mac, not from the device. Origins reachable \
                  only from the device won't work."
                .to_string(),
        }
    }

    /// hosts_notice is the editor's notice when a pattern doesn't name a host.
    pub fn hosts_notice(&self) -> String {
        match *self {
            TRANSPORT_ANDROID_AGENT => {
                "This pattern doesn't name a host. Tell Jaca which hosts to route through your \
                 Mac — only these leave the device's own network."
            }
            TRANSPORT_IOS_SIMULATOR_AGENT => {
                "This pattern doesn't name a host. Tell Jaca which hosts to divert — only these \
                 are answered by Jaca; everything else the app requests is untouched."
            }
            _ => "This pattern doesn't name a host. Tell Jaca which hosts this rule applies to.",
        }
        .to_string()
    }

    /// capture_detail is the capture chooser's line for the transport, which names what it can't
    /// see.
    pub fn capture_detail(&self) -> String {
        match *self {
            TRANSPORT_ANDROID_AGENT => {
                "Inspect one debuggable Android app in-process — no proxy or CA, with call stacks."
            }
            TRANSPORT_IOS_SIMULATOR_AGENT => {
                "Inspect one Simulator app in-process — no proxy or CA. URLSession only: \
                 WKWebView, background sessions and raw sockets aren't seen."
            }
            TRANSPORT_COMPANION_METADATA => {
                "Receive per-app traffic from the Jaca mobile agent over the network."
            }
            _ => "Decrypt HTTPS device-wide through a proxy the device is set to trust.",
        }
        .to_string()
    }
}

/// AGENT_CHOOSER_DETAIL is the chooser row that covers both agent transports, shown before the
/// platform is known.
pub const AGENT_CHOOSER_DETAIL: &str = "Inspect one app in-process — no proxy or CA. Android: call stacks included. \
     iOS Simulator: URLSession only.";

/// stack_label is the name of an agent-reported HTTP stack. Only the Android agent reports one.
pub fn stack_label(http_stack: &str) -> String {
    match http_stack {
        "urlconnection" => "HttpURLConnection".to_string(),
        _ => http_stack.to_string(),
    }
}

// The decoders below read the JSON text the way the Go UnmarshalJSON methods read it: into a
// struct of pointers to untagged fields, where a key matches a field without case, the last of
// a repeated key wins, a null is a nil pointer, and a value of the wrong type fails the decode.

/// OvrFields is a JSON object's members in the order they were written. A null is an object
/// with no members, as json.Unmarshal leaves a struct alone for one.
struct OvrFields(Vec<(String, Box<RawValue>)>);

impl OvrFields {
    fn parse(text: &str) -> Res<OvrFields> {
        if text.trim() == "null" {
            return Ok(OvrFields(Vec::new()));
        }
        Ok(serde_json::from_str::<OvrFields>(text)?)
    }

    /// raw is the text of the last member whose key matches name without case.
    fn raw(&self, name: &str) -> Option<&str> {
        self.0.iter().rev().find(|(key, _)| ovr_fold_eq(key, name)).map(|(_, value)| value.get())
    }

    /// all is the text of every member whose key matches name without case, in order.
    fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.0.iter().filter(move |(key, _)| ovr_fold_eq(key, name)).map(|(_, value)| value.get())
    }

    /// opt decodes a pointer field: None for a missing key or a null. json.Unmarshal decodes a
    /// repeated key each time it appears, so an earlier value of the wrong type fails the decode
    /// too; the last value is the one kept, and a null sets the pointer back to nil.
    fn opt<T: DeserializeOwned + Default>(&self, name: &str) -> Res<Option<T>> {
        let mut out = None;
        for text in self.all(name) {
            out = match text {
                "null" => None,
                text => Some(unmarshal::<T>(text)?),
            };
        }
        Ok(out)
    }

    /// slice decodes a pointer-to-slice field the way json.Unmarshal does when the key repeats:
    /// a later array decodes into the slice the earlier one left, so its elements land on the old
    /// ones (and on the old backing array past the length). None for a missing key or a null.
    fn slice<T: OvrMerge>(&self, name: &str) -> Res<Option<Vec<T>>> {
        let mut out: Option<OvrSlice<T>> = None;
        for text in self.all(name) {
            ovr_slice_into(&mut out, text)?;
        }
        Ok(out.map(OvrSlice::into_vec))
    }
}

/// OvrMerge is a value json.Unmarshal decodes into in place: a null leaves it as it is, and an
/// object sets only the keys it has.
trait OvrMerge: Default + Clone {
    fn merge(&mut self, text: &str) -> Res<()>;
}

impl OvrMerge for String {
    fn merge(&mut self, text: &str) -> Res<()> {
        if text != "null" {
            *self = unmarshal::<String>(text)?;
        }
        Ok(())
    }
}

impl OvrMerge for HeaderPair {
    fn merge(&mut self, text: &str) -> Res<()> {
        let f = OvrFields::parse(text)?;
        for (key, value) in &f.0 {
            if ovr_fold_eq(key, "name") {
                self.name.merge(value.get())?;
            } else if ovr_fold_eq(key, "value") {
                self.value.merge(value.get())?;
            }
        }
        Ok(())
    }
}

/// OvrScope is a ruleScope as json.Unmarshal fills it: two slices it decodes into in place.
#[derive(Default)]
struct OvrScope {
    device_ids: Option<OvrSlice<String>>,
    app_ids: Option<OvrSlice<String>>,
}

impl OvrScope {
    fn merge(&mut self, text: &str) -> Res<()> {
        let f = OvrFields::parse(text)?;
        for (key, value) in &f.0 {
            if ovr_fold_eq(key, "DeviceIDs") {
                ovr_slice_into(&mut self.device_ids, value.get())?;
            } else if ovr_fold_eq(key, "AppIDs") {
                ovr_slice_into(&mut self.app_ids, value.get())?;
            }
        }
        Ok(())
    }

    fn into_scope(self) -> RuleScope {
        RuleScope {
            device_ids: self.device_ids.map(OvrSlice::into_vec).unwrap_or_default(),
            app_ids: self.app_ids.map(OvrSlice::into_vec).unwrap_or_default(),
        }
    }
}

/// OvrSlice is a Go slice: the elements up to len, over a backing array that keeps what earlier
/// decodes wrote past it.
#[derive(Default)]
struct OvrSlice<T> {
    backing: Vec<T>,
    len: usize,
}

impl<T> OvrSlice<T> {
    fn into_vec(mut self) -> Vec<T> {
        self.backing.truncate(self.len);
        self.backing
    }
}

/// ovr_slice_into decodes one JSON value into a slice field as json.Unmarshal does: a null makes
/// it nil, an empty array a new empty slice, and any other array decodes element by element into
/// what the slice holds.
fn ovr_slice_into<T: OvrMerge>(slot: &mut Option<OvrSlice<T>>, text: &str) -> Res<()> {
    if text == "null" {
        *slot = None;
        return Ok(());
    }
    let elements = unmarshal::<Vec<Box<RawValue>>>(text)?;
    if elements.is_empty() {
        *slot = Some(OvrSlice { backing: Vec::new(), len: 0 });
        return Ok(());
    }
    let s = slot.get_or_insert_with(|| OvrSlice { backing: Vec::new(), len: 0 });
    for (i, element) in elements.iter().enumerate() {
        if i >= s.backing.len() {
            s.backing.push(T::default());
        }
        s.backing[i].merge(element.get())?;
    }
    s.len = elements.len();
    Ok(())
}

impl<'de> Deserialize<'de> for OvrFields {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Members;
        impl<'de> serde::de::Visitor<'de> for Members {
            type Value = OvrFields;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<OvrFields, A::Error> {
                let mut out = Vec::new();
                while let Some(entry) = map.next_entry::<String, Box<RawValue>>()? {
                    out.push(entry);
                }
                Ok(OvrFields(out))
            }
        }
        deserializer.deserialize_map(Members)
    }
}

/// ovr_fold_eq is encoding/json's key match: ASCII letters ignore case, and the Kelvin sign and
/// the long s fold to K and S.
fn ovr_fold_eq(a: &str, b: &str) -> bool {
    fn fold(c: char) -> char {
        match c {
            '\u{212A}' => 'K',
            '\u{017F}' => 'S',
            c => c.to_ascii_uppercase(),
        }
    }
    a.chars().map(fold).eq(b.chars().map(fold))
}

fn decode_body_ref(text: &str) -> Res<BodyRef> {
    let f = OvrFields::parse(text)?;
    let (kind, body_text) = (f.opt::<String>("Kind")?, f.opt::<String>("Text")?);
    let (filename, path) = (f.opt::<String>("Filename")?, f.opt::<String>("Path")?);
    let watch = f.opt::<bool>("Watch")?;
    let mut b = BodyRef { kind: "none".to_string(), ..BodyRef::default() };
    match string_or(kind.as_deref(), "none").as_str() {
        "inline" => {
            b = BodyRef {
                kind: "inline".to_string(),
                text: string_or(body_text.as_deref(), ""),
                ..BodyRef::default()
            };
        }
        "blob" => {
            // A blob or file without its name is no body at all.
            let name = string_or(filename.as_deref(), "");
            if !name.is_empty() {
                b = BodyRef { kind: "blob".to_string(), filename: name, ..BodyRef::default() };
            }
        }
        "file" => {
            let path = string_or(path.as_deref(), "");
            if !path.is_empty() {
                b = BodyRef {
                    kind: "file".to_string(),
                    path,
                    watch: watch.unwrap_or(true),
                    ..BodyRef::default()
                };
            }
        }
        _ => {}
    }
    Ok(b)
}

fn decode_respond_spec(text: &str) -> Res<RespondSpec> {
    let f = OvrFields::parse(text)?;
    let status_code = f.opt::<i64>("StatusCode")?;
    let headers = f.slice::<HeaderPair>("Headers")?;
    let body = f.opt::<BodyRef>("Body")?;
    let mut s = default_respond_spec();
    if let Some(code) = status_code {
        s.status_code = code;
    }
    if let Some(headers) = headers {
        s.headers = headers;
    }
    if let Some(body) = body {
        s.body = body;
    }
    Ok(s)
}

fn decode_response_edit(text: &str) -> Res<ResponseEdit> {
    let f = OvrFields::parse(text)?;
    let status_code = f.opt::<i64>("StatusCode")?;
    let header_mode = f.opt::<String>("HeaderMode")?;
    let headers = f.slice::<HeaderPair>("Headers")?;
    let remove_headers = f.slice::<String>("RemoveHeaders")?;
    let body = f.opt::<BodyRef>("Body")?;
    let mode = string_or(header_mode.as_deref(), "merge");
    if mode != "merge" && mode != "replace" {
        // The app fails the rule on a header mode it doesn't know; so does this.
        return Err(format!("unknown header mode {}", go_quote(&mode)).into());
    }
    Ok(ResponseEdit {
        status_code,
        header_mode: mode,
        headers: headers.unwrap_or_default(),
        remove_headers: remove_headers.unwrap_or_default(),
        body,
    })
}

fn decode_rule_action(text: &str) -> Res<RuleAction> {
    let f = OvrFields::parse(text)?;
    let kind = f.opt::<String>("Kind")?;
    let respond = f.opt::<RespondSpec>("Respond")?;
    let edit_response = f.opt::<ResponseEdit>("EditResponse")?;
    let map_remote = f.opt::<String>("MapRemote")?;
    Ok(match string_or(kind.as_deref(), "respond").as_str() {
        "editResponse" => RuleAction {
            kind: "editResponse".to_string(),
            edit: edit_response
                .unwrap_or(ResponseEdit { header_mode: "merge".to_string(), ..ResponseEdit::default() }),
            ..RuleAction::default()
        },
        "mapRemote" => RuleAction {
            kind: "mapRemote".to_string(),
            map_remote: string_or(map_remote.as_deref(), ""),
            ..RuleAction::default()
        },
        _ => RuleAction {
            kind: "respond".to_string(),
            respond: respond.unwrap_or_else(default_respond_spec),
            ..RuleAction::default()
        },
    })
}

fn decode_rule_matcher(text: &str) -> Res<RuleMatcher> {
    let f = OvrFields::parse(text)?;
    let pattern = f.opt::<String>("Pattern")?;
    let kind = f.opt::<String>("Kind")?;
    let methods = f.slice::<String>("Methods")?;
    let kind = string_or(kind.as_deref(), "glob");
    if kind != "glob" && kind != "regex" {
        // The app fails the rule on a matcher kind it doesn't know; so does this.
        return Err(format!("unknown matcher kind {}", go_quote(&kind)).into());
    }
    Ok(RuleMatcher { pattern: string_or(pattern.as_deref(), ""), kind, methods: methods.unwrap_or_default() })
}

fn decode_override_rule(text: &str) -> Res<OverrideRule> {
    let f = OvrFields::parse(text)?;
    let id = f.opt::<String>("ID")?;
    let name = f.opt::<String>("Name")?;
    let enabled = f.opt::<bool>("Enabled")?;
    let matcher = f.opt::<RuleMatcher>("Matcher")?;
    let mut scope: Option<OvrScope> = None;
    for text in f.all("Scope") {
        // A ruleScope has no decoder of its own: a repeated key decodes into the earlier value.
        if text == "null" {
            scope = None;
        } else {
            scope.get_or_insert_with(OvrScope::default).merge(text)?;
        }
    }
    let scope = scope.map(OvrScope::into_scope);
    let action = f.opt::<RuleAction>("Action")?;
    let delay_millis = f.opt::<i64>("DelayMillis")?;
    let created_at = f.raw("CreatedAt").unwrap_or("");
    let divert_hosts = f.slice::<String>("DivertHosts")?;
    let group_id = f.opt::<String>("GroupID")?;
    let Some(id) = id.filter(|id| is_uuid(id)) else {
        return Err("override rule without a valid id".into());
    };
    let mut r = OverrideRule {
        id: cw_go_upper(&id),
        name: string_or(name.as_deref(), ""),
        enabled: enabled.unwrap_or(true),
        matcher: RuleMatcher { kind: "glob".to_string(), ..RuleMatcher::default() },
        action: RuleAction {
            kind: "respond".to_string(),
            respond: default_respond_spec(),
            ..RuleAction::default()
        },
        created_at: decode_wire_date(created_at),
        ..OverrideRule::default()
    };
    if let Some(matcher) = matcher {
        r.matcher = matcher;
    }
    if let Some(scope) = scope {
        r.scope = scope;
    }
    if let Some(action) = action {
        r.action = action;
    }
    if let Some(delay) = delay_millis {
        r.delay_millis = delay;
    }
    if let Some(hosts) = divert_hosts {
        r.routed_hosts = hosts;
    }
    // A group id that is no UUID names no group: the rule is ungrouped, not lost.
    let id = string_or(group_id.as_deref(), "");
    if is_uuid(&id) {
        r.group_id = cw_go_upper(&id);
    }
    Ok(r)
}

fn decode_override_group(text: &str) -> Res<OverrideGroup> {
    let f = OvrFields::parse(text)?;
    let id = f.opt::<String>("ID")?;
    let name = f.opt::<String>("Name")?;
    let enabled = f.opt::<bool>("Enabled")?;
    let created_at = f.raw("CreatedAt").unwrap_or("");
    let parent_id = f.opt::<String>("ParentID")?;
    let Some(id) = id.filter(|id| is_uuid(id)) else {
        return Err("override group without a valid id".into());
    };
    let mut g = OverrideGroup {
        id: cw_go_upper(&id),
        name: string_or(name.as_deref(), ""),
        enabled: enabled.unwrap_or(true),
        created_at: decode_wire_date(created_at),
        parent_id: String::new(),
    };
    // A parent id that is no UUID names no group: the group is at the top level, not lost.
    let id = string_or(parent_id.as_deref(), "");
    if is_uuid(&id) {
        g.parent_id = cw_go_upper(&id);
    }
    Ok(g)
}

/// OvrArmingWire is an arming as the state carries it; the app requires both keys.
#[derive(Deserialize, Default)]
#[serde(default)]
struct OvrArmingWire {
    #[serde(rename = "Target")]
    target: Option<InterceptTarget>,
    #[serde(rename = "State")]
    state: Option<ArmingState>,
}

/// OvrArmingOut is an arming as the state encodes it.
#[derive(Serialize)]
struct OvrArmingOut<'a> {
    #[serde(rename = "target")]
    target: &'a InterceptTarget,
    #[serde(rename = "state")]
    state: &'a ArmingState,
}

fn decode_overrides_state(text: &str) -> Res<OverridesState> {
    let f = OvrFields::parse(text)?;
    let field = |name: &str| f.raw(name).unwrap_or("");
    let mut s = OverridesState { master_enabled: true, ..OverridesState::default() };
    s.rules = decode_each::<OverrideRule>(field("Rules"));
    let groups_raw = field("Groups");
    s.has_groups =
        !groups_raw.is_empty() && matches!(unmarshal::<Option<Vec<Box<RawValue>>>>(groups_raw), Ok(Some(_)));
    // A group listed twice is shown once, where it first appears.
    let mut seen: HashMap<String, bool> = HashMap::new();
    for g in decode_each::<OverrideGroup>(groups_raw) {
        if !seen.contains_key(&g.id) {
            seen.insert(g.id.clone(), true);
            s.groups.push(g);
        }
    }
    for a in decode_each::<OvrArmingWire>(field("Armings")) {
        // The app requires both keys of an arming.
        if let (Some(target), Some(state)) = (a.target, a.state) {
            s.armings.push(OverrideArming { target, state });
        }
    }
    if let Ok(Some(master)) = unmarshal::<Option<bool>>(field("MasterEnabled")) {
        s.master_enabled = master;
    }
    if let Ok(Some(counts)) = unmarshal::<Option<HashMap<String, i64>>>(field("HitCounts")) {
        s.hit_counts = counts;
    }
    if let Ok(Some(hits)) = unmarshal::<Option<HashMap<String, String>>>(field("LastHitAt")) {
        s.last_hit_at = hits;
    }
    if let Ok(activity) = unmarshal::<String>(field("LastActivity")) {
        s.last_activity = activity;
    }
    if let Ok(reclaimed) = unmarshal::<i64>(field("ReclaimedTunnelCount")) {
        s.reclaimed_tunnel_count = reclaimed;
    }
    Ok(s)
}
