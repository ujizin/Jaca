//! Port of cloud_test.go.
//!
//! These port the Swift tests that freeze the Cloud Logging logic (CloudLogQueryTests,
//! CloudLoggingCoreTests, CloudLabelOrderingTests, CloudConsoleURLTests, CloudSqlMappingTests,
//! CloudMigrationTests and the wire cases of DaemonCloudTests), and add the wire payloads the
//! daemon sends and the feed's state machine.

use std::collections::BTreeMap;
use std::rc::Rc;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::value::RawValue;

use super::*;
use crate::*;

const WIRE_CLOUD_STATE: &str = r#"{"authState":{"account":"dev@example.com","state":"authenticated"},"binaryPath":"/opt/homebrew/bin/gcloud","isDetecting":false,"projects":[{"displayName":"Prod","favoriteLabelKeysByLogName":{"projects/acme-prod/logs/stdout":["user_id"]},"labelExampleRulesByLogName":{"projects/acme-prod/logs/stdout":{"tag":{"all":true,"count":1}}},"labelKeysByLogName":{"":["tag"],"projects/acme-prod/logs/stdout":["tag","user_id"]},"logNames":["projects/acme-prod/logs/run.googleapis.com%2Frequests","projects/acme-prod/logs/stdout"],"projectID":"acme-prod","selectedLogName":"projects/acme-prod/logs/stdout"}],"queryTemplates":[{"id":"9B2F6C1E-3D4A-4F7B-8A21-0C5D6E7F8A9B","name":"auth errors","query":{"labelCombineOr":false,"labelConditions":[{"id":"1F0E8D7C-6B5A-4938-8271-605F4E3D2C1B","key":"tag","mode":"exact","scope":"entry","value":"auth"}],"minSeverity":500,"severitySet":[],"textCombineOr":true,"textConditions":[{"id":"7C1D2E3F-4A5B-4C6D-8E7F-9A0B1C2D3E4F","mode":"contains","value":"timeout"}]}}],"sqlTemplates":[{"id":"0A1B2C3D-4E5F-4A6B-8C7D-9E0F1A2B3C4D","name":"errors","sql":"SELECT insert_id, seq, text_payload FROM log_entry WHERE severity >= 500 ORDER BY seq DESC LIMIT 500;"}]}"#;

const WIRE_CLOUD_ENTRY: &str = r#"{"httpRequestSummary":"GET https://api.acme.com/v1/users → 200 · 0.012s","insertId":"6703f1a2000b1c2d","labels":{"tag":"auth","user_id":"42"},"logId":"stdout","logName":"projects/acme-prod/logs/stdout","message":"login ok user=42","payloadKind":"text","raw":"{\n  \"insertId\" : \"6703f1a2000b1c2d\"\n}","receiveTimestamp":1791374400.512,"resourceLabels":{"service_name":"api"},"resourceType":"cloud_run_revision","seq":1099511627776,"severity":200,"spanId":"00f067aa0ba902b7","timestamp":1791374400.123,"trace":"projects/acme-prod/traces/4bf92f35"}"#;

const WIRE_CLOUD_STREAM_STATE: &str =
    r#"{"hasData":true,"hasMoreOlder":true,"isLoading":false,"isRunning":true,"olderLoading":false}"#;

const WIRE_CLOUD_SESSION_INFO: &str = r#"{"config":{"logName":"projects/acme-prod/logs/stdout","projectID":"acme-prod","query":{"labelCombineOr":false,"labelConditions":[],"severitySet":[],"textCombineOr":true,"textConditions":[]},"timeRange":{"last":{"minutes":15}}},"existed":false,"id":"5E0C1B7A-9D2F-4C3E-8B6A-1F2E3D4C5B6A","state":{"hasData":false,"hasMoreOlder":true,"isLoading":false,"isRunning":false,"olderLoading":false}}"#;

const WIRE_CLOUD_SQL_RESULT: &str = r#"{"columns":["insert_id","seq","time","severity_name","log_id","text_payload"],"rows":[["6703f1a2000b1c2d","1099511627776","2026-10-07 09:00:00","INFO","stdout","login ok user=42"],[null,"2",null,null,null,null]]}"#;

/// round_trip decodes a wire payload and checks that encoding it again loses nothing.
fn round_trip<T: DeserializeOwned + Default + Serialize>(wire: &str) -> T {
    let value: T = match unmarshal(wire) {
        Ok(v) => v,
        Err(err) => panic!("decode: {err}"),
    };
    let encoded = match marshal(&value) {
        Ok(e) => e,
        Err(err) => panic!("encode: {err}"),
    };
    assert!(same_json(&encoded, wire), "round trip changed the payload:\n got {encoded}\nwant {wire}");
    value
}

fn must_decode<T: DeserializeOwned + Default>(wire: &str) -> T {
    match unmarshal(wire) {
        Ok(v) => v,
        Err(err) => panic!("decode {wire}: {err}"),
    }
}

fn utc(year: i64, month: i64, day: i64, hour: i64, min: i64, sec: i64, nsec: i64) -> GoTime {
    go_time::date(year, month, day, hour, min, sec, nsec, go_time::Loc::Utc)
}

#[test]
fn cloud_state_wire() {
    let s = round_trip::<CloudState>(WIRE_CLOUD_STATE);
    assert!(
        s.binary_path == "/opt/homebrew/bin/gcloud" && !s.is_detecting,
        "binary {:?} detecting {}",
        s.binary_path,
        s.is_detecting
    );
    let want = CloudAuthState {
        state: CLOUD_AUTH_AUTHENTICATED.to_string(),
        account: "dev@example.com".to_string(),
    };
    assert_eq!(s.auth_state, want, "auth = {:?}, want {:?}", s.auth_state, want);
    let p = s.project("acme-prod").expect("project acme-prod not found");
    assert!(
        p.title() == "Prod"
            && p.selected_log_name == "projects/acme-prod/logs/stdout"
            && p.log_names.len() == 2,
        "project = {p:?}"
    );
    assert_eq!(p.label_keys(), vec!["tag", "user_id"], "labelKeys = {:?}", p.label_keys());
    assert_eq!(p.favorite_label_keys(), vec!["user_id"], "favoriteLabelKeys = {:?}", p.favorite_label_keys());
    let got = p
        .label_example_rules_by_log_name
        .get("projects/acme-prod/logs/stdout")
        .and_then(|rules| rules.get("tag"))
        .copied()
        .unwrap_or_default();
    assert_eq!(got, LabelExampleRule { all: true, count: 1 }, "rule = {got:?}");
    assert!(s.project("other").is_none(), "found a project that isn't there");
    let q = &s.query_templates[0];
    assert!(
        q.id == "9B2F6C1E-3D4A-4F7B-8A21-0C5D6E7F8A9B" && q.name == "auth errors" && q.raw_filter.is_empty(),
        "query template = {q:?}"
    );
    assert!(
        q.query.min_severity == Some(500) && q.query.text_combine_or && !q.query.label_combine_or,
        "query = {:?}",
        q.query
    );
    let want = LabelCondition {
        id: "1F0E8D7C-6B5A-4938-8271-605F4E3D2C1B".to_string(),
        key: "tag".to_string(),
        scope: "entry".to_string(),
        mode: "exact".to_string(),
        value: "auth".to_string(),
    };
    assert_eq!(q.query.label_conditions[0], want, "label condition = {:?}", q.query.label_conditions[0]);
    assert!(
        s.sql_templates[0].name == "errors" && s.sql_templates[0].sql.starts_with("SELECT insert_id"),
        "sql template = {:?}",
        s.sql_templates[0]
    );
}

/// cloud_state_decode_defaults is CloudState's tolerant decoder: missing keys take the
/// defaults, and one bad record or an unreadable authState can't cost the rest.
#[test]
fn cloud_state_decode_defaults() {
    let s = must_decode::<CloudState>("{}");
    assert!(
        s.auth_state.state == CLOUD_AUTH_UNKNOWN && s.binary_path.is_empty() && s.projects.is_empty(),
        "empty state = {s:?}"
    );
    let encoded = marshal(&s).unwrap();
    let want = r#"{"authState":{"state":"unknown"},"isDetecting":false,"projects":[],"queryTemplates":[],"sqlTemplates":[]}"#;
    assert!(same_json(&encoded, want), "empty state encodes as {encoded}");

    let s = must_decode::<CloudState>(
        r#"{"authState":7,"projects":[{"projectID":"good"},{"displayName":"no id"},{"projectID":"good2"}],
		"queryTemplates":[{"name":"a"},{"name":"b","query":{"minSeverity":123}},{"id":"not-a-uuid"}],
		"sqlTemplates":[{"sql":"SELECT 1"},7]}"#,
    );
    assert_eq!(s.auth_state.state, CLOUD_AUTH_UNKNOWN, "auth = {:?}", s.auth_state);
    assert!(
        s.projects.len() == 2 && s.projects[0].project_id == "good" && s.projects[1].project_id == "good2",
        "projects = {:?}",
        s.projects
    );
    assert!(
        s.query_templates.len() == 1
            && s.query_templates[0].name == "a"
            && is_uuid(&s.query_templates[0].id)
            && s.query_templates[0].query.text_combine_or,
        "query templates = {:?}",
        s.query_templates
    );
    assert!(
        s.sql_templates.len() == 1 && s.sql_templates[0].sql == "SELECT 1" && is_uuid(&s.sql_templates[0].id),
        "sql templates = {:?}",
        s.sql_templates
    );
}

/// cloud_auth_and_add_result_wire is DaemonCloudTests.test_cloudStateAndAuth_roundTrip.
#[test]
fn cloud_auth_and_add_result_wire() {
    let auth = |state: &str, account: &str| CloudAuthState {
        state: state.to_string(),
        account: account.to_string(),
    };
    let auth_cases = [
        (r#"{"state":"later"}"#, auth("unknown", "")),
        ("{}", auth("unknown", "")),
        (r#"{"state":"notInstalled","account":"x"}"#, auth("notInstalled", "")),
        (r#"{"state":"notAuthenticated"}"#, auth("notAuthenticated", "")),
        (r#"{"state":"authenticated"}"#, auth("authenticated", "")),
        (r#"{"state":"authenticated","account":"me@example.com"}"#, auth("authenticated", "me@example.com")),
    ];
    for (wire, want) in auth_cases {
        let got = must_decode::<CloudAuthState>(wire);
        assert_eq!(got, want, "{wire} = {got:?}, want {want:?}");
    }
    let add = |result: &str, message: &str| CloudAddResult {
        result: result.to_string(),
        message: message.to_string(),
    };
    let encode_cases: [(Res<String>, String, &str); 6] = [
        (
            marshal(&CloudAuthState::default()),
            format!("{:?}", CloudAuthState::default()),
            r#"{"state":"unknown"}"#,
        ),
        (
            marshal(&auth("notInstalled", "")),
            format!("{:?}", auth("notInstalled", "")),
            r#"{"state":"notInstalled"}"#,
        ),
        (
            marshal(&auth("authenticated", "")),
            format!("{:?}", auth("authenticated", "")),
            r#"{"state":"authenticated","account":""}"#,
        ),
        (marshal(&add("added", "")), format!("{:?}", add("added", "")), r#"{"result":"added"}"#),
        (
            marshal(&add("alreadyExists", "")),
            format!("{:?}", add("alreadyExists", "")),
            r#"{"result":"alreadyExists"}"#,
        ),
        (
            marshal(&add("failure", "x")),
            format!("{:?}", add("failure", "x")),
            r#"{"result":"failure","message":"x"}"#,
        ),
    ];
    for (encoded, value, want) in encode_cases {
        match encoded {
            Ok(encoded) => assert!(same_json(&encoded, want), "{value} encodes as {encoded}, want {want}"),
            Err(err) => panic!("{value} encodes as ({err}), want {want}"),
        }
    }
    let add_cases = [
        (r#"{"result":"added"}"#, add("added", "")),
        (r#"{"result":"alreadyExists","message":"ignored"}"#, add("alreadyExists", "")),
        (r#"{"result":"failure","message":"x"}"#, add("failure", "x")),
        (r#"{"result":"later"}"#, add("failure", "")),
        ("{}", add("failure", "")),
    ];
    for (wire, want) in add_cases {
        let got = must_decode::<CloudAddResult>(wire);
        assert_eq!(got, want, "{wire} = {got:?}, want {want:?}");
    }
}

#[test]
fn cloud_entry_wire() {
    let e = round_trip::<CloudEntry>(WIRE_CLOUD_ENTRY);
    assert!(
        e.seq == 1 << 40
            && e.insert_id == "6703f1a2000b1c2d"
            && e.severity == 200
            && e.payload_kind == "text",
        "entry = {e:?}"
    );
    assert!(
        e.log_id == "stdout"
            && e.message == "login ok user=42"
            && e.tag() == "auth"
            && e.resource_labels.get("service_name").map(String::as_str) == Some("api"),
        "entry = {e:?}"
    );
    assert!(
        e.http_request_summary == "GET https://api.acme.com/v1/users → 200 · 0.012s"
            && !e.trace.is_empty()
            && e.span_id == "00f067aa0ba902b7",
        "entry = {e:?}"
    );
    assert_eq!(e.raw, "{\n  \"insertId\" : \"6703f1a2000b1c2d\"\n}", "raw = {:?}", e.raw);
    assert_eq!(e.receive_timestamp, Some(1791374400.512), "receiveTimestamp = {:?}", e.receive_timestamp);
    let got =
        go_time::format(&e.time().with_timezone(&chrono::Utc).fixed_offset(), "2006-01-02T15:04:05.000Z");
    assert_eq!(got, "2026-10-07T12:00:00.123Z", "time = {got}");
}

/// cloud_entry_decode_defaults is CloudLogEntry's tolerant decoder: only seq is required.
#[test]
fn cloud_entry_decode_defaults() {
    let e = must_decode::<CloudEntry>(r#"{"seq":42}"#);
    let want = CloudEntry { seq: 42, payload_kind: "text".to_string(), ..Default::default() };
    assert_eq!(e, want, "minimal entry = {e:?}");
    let encoded = marshal(&e).unwrap();
    let want =
        r#"{"seq":42,"timestamp":0,"severity":0,"logName":"","logId":"","message":"","payloadKind":"text"}"#;
    assert!(same_json(&encoded, want), "minimal entry encodes as {encoded}");

    type Check = fn(&CloudEntry) -> bool;
    let cases: [(&str, &str, Check); 9] = [
        ("raw falls back to the message", r#"{"seq":1,"message":"m"}"#, |e| e.raw == "m"),
        ("raw kept when present", r#"{"seq":1,"message":"m","raw":"{}"}"#, |e| e.raw == "{}"),
        ("unknown severity is DEFAULT", r#"{"seq":1,"severity":250}"#, |e| e.severity == 0),
        ("severity of the wrong type is DEFAULT", r#"{"seq":1,"severity":"ERROR"}"#, |e| e.severity == 0),
        ("known severity", r#"{"seq":1,"severity":800}"#, |e| e.severity == 800),
        ("unknown payload kind is text", r#"{"seq":1,"payloadKind":"later"}"#, |e| e.payload_kind == "text"),
        ("payload kind none", r#"{"seq":1,"payloadKind":"none"}"#, |e| e.payload_kind == "none"),
        ("null fields", r#"{"seq":1,"trace":null,"labels":null,"receiveTimestamp":null}"#, |e| {
            e.trace.is_empty() && e.labels.is_empty() && e.receive_timestamp.is_none()
        }),
        ("unknown keys", r#"{"seq":1,"isSynthetic":false,"later":[1,2]}"#, |e| e.seq == 1),
    ];
    for (name, wire, check) in cases {
        let e = must_decode::<CloudEntry>(wire);
        assert!(check(&e), "{name}: {e:?}");
    }

    assert!(unmarshal::<CloudEntry>(r#"{"message":"no seq"}"#).is_err(), "an entry without a seq decoded");
    // A batch with one bad entry keeps the rest.
    let batch = decode_each::<CloudEntry>(r#"[{"seq":1},{"message":"no seq"},{"seq":3}]"#);
    assert!(batch.len() == 2 && batch[0].seq == 1 && batch[1].seq == 3, "batch = {batch:?}");
}

#[test]
fn cloud_stream_state_wire() {
    let s = round_trip::<CloudStreamState>(WIRE_CLOUD_STREAM_STATE);
    let want =
        CloudStreamState { is_running: true, has_more_older: true, has_data: true, ..Default::default() };
    assert_eq!(s, want, "state = {s:?}");
    let got = must_decode::<CloudStreamState>("{}");
    assert_eq!(got, CloudStreamState { has_more_older: true, ..Default::default() }, "empty state = {got:?}");
    let with_message = round_trip::<CloudStreamState>(
        r#"{"hasData":false,"hasMoreOlder":false,"isLoading":false,"isRunning":false,"olderLoading":true,"statusMessage":"gcloud isn't installed."}"#,
    );
    assert!(
        with_message.status_message == "gcloud isn't installed."
            && !with_message.has_more_older
            && with_message.older_loading,
        "state = {with_message:?}"
    );
}

#[test]
fn cloud_stream_state_null_has_more_older_stays_true() {
    // json.Unmarshal leaves a bool unchanged on null, so plain{HasMoreOlder: true} keeps true.
    let s = must_decode::<CloudStreamState>(r#"{"isRunning":true,"hasMoreOlder":null}"#);
    assert_eq!(
        s,
        CloudStreamState { is_running: true, has_more_older: true, ..Default::default() },
        "state = {s:?}"
    );
    let info = must_decode::<CloudSessionInfo>(r#"{"id":"x","state":{"hasMoreOlder":null}}"#);
    assert!(info.state.has_more_older, "info = {info:?}");
}

#[test]
fn cloud_wire_repeated_key_with_a_later_null_keeps_the_earlier_value() {
    // json.Unmarshal ignores a null for a non-pointer field, so a key that repeats with a later
    // null keeps the value before it (Go output in the comments).
    let cfg = must_decode::<CloudStreamConfig>(
        r#"{"projectID":"p","timeRange":{"last":{"minutes":5}},"timeRange":null}"#,
    );
    assert_eq!(cfg.time_range, CloudTimeRange { minutes: 5, ..Default::default() }); // Last 5m
    let cfg = must_decode::<CloudStreamConfig>(r#"{"timeRange":null,"timeRange":null}"#);
    assert_eq!(cfg.time_range, new_cloud_stream_config("").time_range); // Last 15m
    let cfg = must_decode::<CloudStreamConfig>(
        r#"{"projectID":"p","projectID":null,"logName":"l","logName":null,"rawFilter":"f","rawFilter":null}"#,
    );
    assert_eq!((cfg.project_id.as_str(), cfg.log_name.as_str(), cfg.raw_filter.as_str()), ("p", "l", "f"));
    let s = must_decode::<CloudStreamState>(r#"{"hasMoreOlder":false,"hasMoreOlder":null}"#);
    assert!(!s.has_more_older, "state = {s:?}"); // false
    let s =
        must_decode::<CloudStreamState>(r#"{"hasMoreOlder":false,"hasMoreOlder":null,"hasMoreOlder":null}"#);
    assert!(!s.has_more_older, "state = {s:?}");
    let s = must_decode::<CloudStreamState>(r#"{"hasMoreOlder":null,"hasMoreOlder":null}"#);
    assert!(s.has_more_older, "state = {s:?}");
    assert!(unmarshal::<CloudStreamState>(r#"{"hasMoreOlder":"x","hasMoreOlder":true}"#).is_err());
    let auth = must_decode::<CloudAuthState>(r#"{"state":"authenticated","account":"a","account":null}"#);
    assert_eq!(auth.account, "a"); // Signed in as a
    let add = must_decode::<CloudAddResult>(r#"{"result":"failure","message":"boom","message":null}"#);
    assert_eq!(add.message, "boom");
    let p = must_decode::<CloudProject>(
        r#"{"projectID":"x","displayName":"d","displayName":null,"selectedLogName":"s","selectedLogName":null}"#,
    );
    assert_eq!((p.display_name.as_str(), p.selected_log_name.as_str()), ("d", "s"));
    let t = must_decode::<TextCondition>(r#"{"value":"v","value":null}"#);
    assert_eq!(t.value, "v");
    let l = must_decode::<LabelCondition>(r#"{"key":"k","key":null,"value":"v","value":null}"#);
    assert_eq!((l.key.as_str(), l.value.as_str()), ("k", "v"));
    let q = must_decode::<CloudQuery>(r#"{"labelCombineOr":true,"labelCombineOr":null}"#);
    assert!(q.label_combine_or);
    let qt =
        must_decode::<CloudQueryTemplate>(r#"{"name":"n","name":null,"rawFilter":"f","rawFilter":null}"#);
    assert_eq!((qt.name.as_str(), qt.raw_filter.as_str()), ("n", "f"));
    let st = must_decode::<CloudSqlTemplate>(r#"{"name":"n","name":null,"sql":"s","sql":null}"#);
    assert_eq!((st.name.as_str(), st.sql.as_str()), ("n", "s"));
    // A slice is not kept: Go resets it to nil on a null.
    let db = must_decode::<DbResultSet>(r#"{"columns":["a"],"columns":null}"#);
    assert!(db.columns.is_empty());
}

#[test]
fn cloud_session_info_wire() {
    let info = round_trip::<CloudSessionInfo>(WIRE_CLOUD_SESSION_INFO);
    assert!(info.id == "5E0C1B7A-9D2F-4C3E-8B6A-1F2E3D4C5B6A" && !info.existed, "info = {info:?}");
    let cfg = &info.config;
    assert!(
        cfg.project_id == "acme-prod"
            && cfg.log_name == "projects/acme-prod/logs/stdout"
            && cfg.raw_filter.is_empty(),
        "config = {cfg:?}"
    );
    assert!(
        cfg.time_range == CloudTimeRange { minutes: 15, ..Default::default() }
            && cfg.query.is_empty()
            && cfg.query.text_combine_or,
        "config = {cfg:?}"
    );
    assert_eq!(
        info.state,
        CloudStreamState { has_more_older: true, ..Default::default() },
        "state = {:?}",
        info.state
    );
    let (entries, older, state) = cloud_topics("5e0c1b7a-9d2f-4c3e-8b6a-1f2e3d4c5b6a");
    assert!(
        entries == format!("cloud.entries.{}", info.id)
            && older == format!("cloud.older.{}", info.id)
            && state == format!("cloud.sstate.{}", info.id),
        "topics = {entries} {older} {state}"
    );
    // Missing parts take a new session's defaults.
    let bare = must_decode::<CloudSessionInfo>(r#"{"id":"X","existed":true}"#);
    assert!(
        bare.existed
            && bare.state.has_more_older
            && bare.config.time_range.minutes == 15
            && bare.config.query.text_combine_or,
        "bare info = {bare:?}"
    );
}

/// The daemon requires projectID, query and timeRange in a config and decodes logName and
/// rawFilter only when present.
#[test]
fn cloud_config_encoding() {
    let empty_query = r#"{"labelCombineOr":false,"labelConditions":[],"severitySet":[],"textCombineOr":true,"textConditions":[]}"#;
    let last15 = r#"{"last":{"minutes":15}}"#;
    let start = utc(2026, 10, 7, 9, 0, 0, 0);
    let end = start + chrono::TimeDelta::minutes(90) + chrono::TimeDelta::milliseconds(250);
    let sev = 400;
    let cases = [
        (
            "a new session",
            new_cloud_stream_config("acme-prod"),
            format!(r#"{{"projectID":"acme-prod","query":{empty_query},"timeRange":{last15}}}"#),
        ),
        (
            "the zero value still has all three",
            CloudStreamConfig::default(),
            format!(
                r#"{{"projectID":"","query":{{"labelCombineOr":false,"labelConditions":[],"severitySet":[],"textCombineOr":false,"textConditions":[]}},"timeRange":{last15}}}"#
            ),
        ),
        (
            "log name and raw filter",
            CloudStreamConfig {
                project_id: "p".to_string(),
                query: new_cloud_query(),
                time_range: CloudTimeRange { minutes: 60, ..Default::default() },
                log_name: "projects/p/logs/stdout".to_string(),
                raw_filter: "severity>=ERROR".to_string(),
            },
            format!(
                r#"{{"projectID":"p","query":{empty_query},"timeRange":{{"last":{{"minutes":60}}}},"logName":"projects/p/logs/stdout","rawFilter":"severity>=ERROR"}}"#
            ),
        ),
        (
            "an absolute range",
            CloudStreamConfig {
                project_id: "p".to_string(),
                query: new_cloud_query(),
                time_range: CloudTimeRange { minutes: 0, start, end },
                ..Default::default()
            },
            format!(
                r#"{{"projectID":"p","query":{empty_query},"timeRange":{{"between":{{"start":"2026-10-07T09:00:00.000Z","end":"2026-10-07T10:30:00.250Z"}}}}}}"#
            ),
        ),
        (
            "a query",
            CloudStreamConfig {
                project_id: "p".to_string(),
                time_range: CloudTimeRange { minutes: 5, ..Default::default() },
                query: CloudQuery {
                    text_conditions: vec![TextCondition {
                        id: "7C1D2E3F-4A5B-4C6D-8E7F-9A0B1C2D3E4F".to_string(),
                        mode: "regex".to_string(),
                        value: "a+".to_string(),
                    }],
                    text_combine_or: true,
                    min_severity: Some(sev),
                    severity_set: vec![500, 600],
                    label_conditions: vec![LabelCondition {
                        id: "1F0E8D7C-6B5A-4938-8271-605F4E3D2C1B".to_string(),
                        key: "tag".to_string(),
                        scope: "resource".to_string(),
                        mode: "notContains".to_string(),
                        value: "x".to_string(),
                    }],
                    label_combine_or: true,
                },
                ..Default::default()
            },
            r#"{"projectID":"p","timeRange":{"last":{"minutes":5}},"query":{"labelCombineOr":true,"labelConditions":[{"id":"1F0E8D7C-6B5A-4938-8271-605F4E3D2C1B","key":"tag","mode":"notContains","scope":"resource","value":"x"}],"minSeverity":400,"severitySet":[500,600],"textCombineOr":true,"textConditions":[{"id":"7C1D2E3F-4A5B-4C6D-8E7F-9A0B1C2D3E4F","mode":"regex","value":"a+"}]}}"#.to_string(),
        ),
    ];
    for (name, cfg, want) in cases {
        let encoded = match marshal(&cfg) {
            Ok(e) => e,
            Err(err) => panic!("{name}: encodes as ({err}), want {want}"),
        };
        if !same_json(&encoded, &want) {
            panic!("{name}: encodes as {encoded}, want {want}");
        }
        let fields: BTreeMap<String, Box<RawValue>> = match unmarshal(&encoded) {
            Ok(f) => f,
            Err(err) => panic!("{name}: {err}"),
        };
        for key in ["projectID", "query", "timeRange"] {
            assert!(fields.contains_key(key), "{name}: {key} is missing from {encoded}");
        }
        // What was encoded decodes to the same config.
        let back = must_decode::<CloudStreamConfig>(&encoded);
        let again = marshal(&back).unwrap();
        assert!(same_json(&again, &encoded), "{name}: decoded and encoded again as {again}");
    }

    // Conditions built without an id or a mode still encode what the daemon requires.
    let encoded = marshal(&CloudQuery {
        text_conditions: vec![TextCondition { value: "x".to_string(), ..Default::default() }],
        label_conditions: vec![LabelCondition {
            key: "k".to_string(),
            value: "v".to_string(),
            ..Default::default()
        }],
        ..Default::default()
    })
    .unwrap();
    let back = must_decode::<CloudQuery>(&encoded);
    let tc = &back.text_conditions[0];
    assert!(is_uuid(&tc.id) && tc.mode == "contains" && tc.value == "x", "text condition = {tc:?}");
    let lc = &back.label_conditions[0];
    assert!(
        is_uuid(&lc.id) && lc.mode == "exact" && lc.scope == "entry" && lc.key == "k",
        "label condition = {lc:?}"
    );
}

#[test]
fn cloud_time_range_wire() {
    let zero = CloudTimeRange::default();
    let cases = [
        ("last", r#"{"last":{"minutes":360}}"#, CloudTimeRange { minutes: 360, ..Default::default() }, false),
        (
            "last of no minutes reads as one",
            r#"{"last":{"minutes":0}}"#,
            CloudTimeRange { minutes: 1, ..Default::default() },
            false,
        ),
        (
            "between, with fractions",
            r#"{"between":{"start":"2026-10-07T09:00:00.000Z","end":"2026-10-07T10:30:00.250Z"}}"#,
            CloudTimeRange {
                minutes: 0,
                start: utc(2026, 10, 7, 9, 0, 0, 0),
                end: utc(2026, 10, 7, 10, 30, 0, 250_000_000),
            },
            false,
        ),
        (
            "between, plain and numeric",
            r#"{"between":{"start":"2026-10-07T09:00:00Z","end":1791374400.5}}"#,
            CloudTimeRange {
                minutes: 0,
                start: utc(2026, 10, 7, 9, 0, 0, 0),
                end: go_time::unix(1791374400, 500_000_000),
            },
            false,
        ),
        ("neither", "{}", zero.clone(), true),
        ("last without minutes", r#"{"last":{}}"#, zero.clone(), true),
        ("between without an end", r#"{"between":{"start":"2026-10-07T09:00:00Z"}}"#, zero.clone(), true),
        (
            "between with a bad date",
            r#"{"between":{"start":"yesterday","end":"2026-10-07T09:00:00Z"}}"#,
            zero.clone(),
            true,
        ),
    ];
    for (name, wire, want, fails) in cases {
        let got = unmarshal::<CloudTimeRange>(wire);
        if fails {
            assert!(got.is_err(), "{name}: decoded as {got:?}");
            continue;
        }
        match got {
            Ok(got) => assert!(
                got.minutes == want.minutes && got.start == want.start && got.end == want.end,
                "{name}: {got:?}, want {want:?}"
            ),
            Err(err) => panic!("{name}: ({err}), want {want:?}"),
        }
    }
}

#[test]
fn db_result_set_wire() {
    let rs = round_trip::<DbResultSet>(WIRE_CLOUD_SQL_RESULT);
    assert!(rs.columns.len() == 6 && rs.rows.len() == 2, "result = {rs:?}");
    assert!(
        rs.rows[0][0].as_deref() == Some("6703f1a2000b1c2d")
            && rs.rows[1][0].is_none()
            && rs.rows[1][1].as_deref() == Some("2"),
        "rows = {:?}",
        rs.rows
    );
}

/// cloud_migration is CloudMigrationTests: JSON written before a field existed still decodes,
/// with the field defaulted.
#[test]
fn cloud_migration() {
    let old = decode_each::<CloudProject>(
        r#"[{"projectID":"p","displayName":"Prod","selectedLogName":"projects/p/logs/x",
		"logNames":["projects/p/logs/x"],"labelKeysByLogName":{"projects/p/logs/x":["env","user_id"]}}]"#,
    );
    assert!(
        old.len() == 1 && old[0].project_id == "p" && old[0].display_name == "Prod",
        "old schema = {old:?}"
    );
    assert_eq!(
        old[0].label_keys_by_log_name.get("projects/p/logs/x").cloned().unwrap_or_default(),
        vec!["env", "user_id"],
        "label keys = {:?}",
        old[0].label_keys_by_log_name
    );
    assert!(
        old[0].favorite_label_keys_by_log_name.is_empty()
            && old[0].label_example_rules_by_log_name.is_empty(),
        "defaults = {:?}",
        old[0]
    );

    let minimal = decode_each::<CloudProject>(r#"[{"projectID":"p","somethingNew":42}]"#);
    assert!(
        minimal.len() == 1
            && minimal[0].project_id == "p"
            && minimal[0].log_names.is_empty()
            && minimal[0].title() == "p",
        "minimal = {minimal:?}"
    );
    let encoded = marshal(&minimal[0]).unwrap();
    let want = r#"{"projectID":"p","displayName":"","logNames":[],"labelKeysByLogName":{},"favoriteLabelKeysByLogName":{},"labelExampleRulesByLogName":{}}"#;
    assert!(same_json(&encoded, want), "minimal project encodes as {encoded}");

    let rule_cases = [
        (r#"{"count":5}"#, LabelExampleRule { all: false, count: 5 }),
        ("{}", LabelExampleRule { all: false, count: 1 }),
        (r#"{"all":true,"count":0}"#, LabelExampleRule { all: true, count: 1 }),
    ];
    for (wire, want) in rule_cases {
        let got = must_decode::<LabelExampleRule>(wire);
        assert_eq!(got, want, "{wire} = {got:?}, want {want:?}");
    }

    let q = must_decode::<CloudQuery>(r#"{"textConditions":[{"value":"boom"}]}"#);
    assert!(
        q.text_conditions.len() == 1
            && q.text_conditions[0].value == "boom"
            && q.text_conditions[0].mode == "contains"
            && q.text_combine_or,
        "old query = {q:?}"
    );
    assert!(is_uuid(&q.text_conditions[0].id), "a missing id became {:?}", q.text_conditions[0].id);
    let lc = must_decode::<LabelCondition>(r#"{"key":"env","value":"prod"}"#);
    assert!(lc.scope == "entry" && lc.mode == "exact", "old label condition = {lc:?}");
    // What the app's decoder rejects is rejected here, so it isn't sent back changed.
    for wire in [
        r#"{"textConditions":[{"mode":"later"}]}"#,
        r#"{"labelConditions":[{"scope":"later"}]}"#,
        r#"{"severitySet":[250]}"#,
        r#"{"textConditions":[{"id":"x"}]}"#,
    ] {
        let bad = unmarshal::<CloudQuery>(wire);
        assert!(bad.is_err(), "{wire} decoded as {bad:?}");
    }
}

/// The filter cases of CloudLogQueryTests.
#[test]
fn cloud_filter_terms() {
    let cases = [
        (match_term("contains", "textPayload", "foo"), r#"textPayload:"foo""#),
        (match_term("exact", "textPayload", "foo"), r#"textPayload="foo""#),
        (match_term("regex", "textPayload", "fo+"), r#"textPayload=~"fo+""#),
        (match_term("notContains", "textPayload", "foo"), r#"NOT textPayload:"foo""#),
        (quote_filter_value(r#"a"b\c"#), r#""a\"b\\c""#),
        // A regex passes backslashes to RE2 as they are; only the quote is escaped.
        (
            match_term("regex", "labels.x", r"^202606(2[7-9]|[3-9]\d)\d{2}$"),
            r#"labels.x=~"^202606(2[7-9]|[3-9]\d)\d{2}$""#,
        ),
        (quote_filter_regex(r#"say "hi"\d"#), r#""say \"hi\"\d""#),
        (match_term("exact", "labels.x", r"a\b"), r#"labels.x="a\\b""#),
        (quote_label_key("env"), "env"),
        (quote_label_key("run.googleapis.com/x"), r#""run.googleapis.com/x""#),
        (quote_label_key(""), r#""""#),
        (label_field("entry", "env"), "labels.env"),
        (label_field("resource", "a.b"), r#"resource.labels."a.b""#),
        // Letters new in Unicode 17 stay bare, as Go's unicode.IsLetter decides.
        (label_field("", "a\u{10940}"), "labels.a\u{10940}"),
        (label_field("", "k\u{31350}"), "labels.k\u{31350}"),
        (label_field("", "a\u{088F}"), "labels.a\u{088F}"),
        (label_field("", "a\u{0C5C}"), "labels.a\u{0C5C}"),
        (label_field("", "\u{16EA0}x"), "labels.\u{16EA0}x"),
        (label_field("", "x\u{10940}"), "labels.x\u{10940}"),
        // A mark is alphabetic but not a letter, so Go quotes the key.
        (label_field("", "a\u{0345}"), "labels.\"a\u{0345}\""),
        (match_mode_label("contains"), "contains"),
        (match_mode_label("exact"), "is exactly"),
        (match_mode_label("regex"), "matches regex"),
        (match_mode_label("notContains"), "doesn't contain"),
    ];
    for (got, want) in cases {
        assert_eq!(got, want, "got {got}, want {want}");
    }
}

fn text(mode: &str, value: &str) -> TextCondition {
    TextCondition { mode: mode.to_string(), value: value.to_string(), ..Default::default() }
}

fn label(key: &str, scope: &str, mode: &str, value: &str) -> LabelCondition {
    LabelCondition {
        key: key.to_string(),
        scope: scope.to_string(),
        mode: mode.to_string(),
        value: value.to_string(),
        ..Default::default()
    }
}

#[test]
fn cloud_query_clauses() {
    let cases: Vec<(&str, CloudQuery, Vec<&str>)> = vec![
        (
            "one text condition, no parentheses",
            CloudQuery {
                text_conditions: vec![text("contains", "boom")],
                text_combine_or: true,
                ..Default::default()
            },
            vec![r#"textPayload:"boom""#],
        ),
        (
            "text conditions OR-ed",
            CloudQuery {
                text_conditions: vec![text("contains", "a"), text("contains", "b")],
                text_combine_or: true,
                ..Default::default()
            },
            vec![r#"(textPayload:"a" OR textPayload:"b")"#],
        ),
        (
            "text conditions AND-ed",
            CloudQuery {
                text_conditions: vec![text("contains", "a"), text("exact", "b")],
                ..Default::default()
            },
            vec![r#"(textPayload:"a" AND textPayload="b")"#],
        ),
        (
            "an empty text condition is skipped",
            CloudQuery { text_conditions: vec![text("contains", "")], ..Default::default() },
            vec![],
        ),
        (
            "a text condition without a mode contains",
            CloudQuery { text_conditions: vec![text("", "x")], ..Default::default() },
            vec![r#"textPayload:"x""#],
        ),
        (
            "min severity",
            CloudQuery { min_severity: Some(400), ..Default::default() },
            vec!["severity>=WARNING"],
        ),
        (
            "min severity DEFAULT is no clause",
            CloudQuery { min_severity: Some(0), ..Default::default() },
            vec![],
        ),
        (
            "one severity",
            CloudQuery { severity_set: vec![500], ..Default::default() },
            vec!["severity=ERROR"],
        ),
        (
            "several severities",
            CloudQuery { severity_set: vec![500, 600], ..Default::default() },
            vec!["severity=(ERROR OR CRITICAL)"],
        ),
        (
            "the severity set wins over the floor",
            CloudQuery { min_severity: Some(200), severity_set: vec![500], ..Default::default() },
            vec!["severity=ERROR"],
        ),
        (
            "entry label, exact",
            CloudQuery {
                label_conditions: vec![label("env", "entry", "exact", "prod")],
                ..Default::default()
            },
            vec![r#"labels.env="prod""#],
        ),
        (
            "resource label, contains",
            CloudQuery {
                label_conditions: vec![label("zone", "resource", "contains", "us")],
                ..Default::default()
            },
            vec![r#"resource.labels.zone:"us""#],
        ),
        (
            "a label key with dots is quoted",
            CloudQuery { label_conditions: vec![label("a.b", "entry", "exact", "x")], ..Default::default() },
            vec![r#"labels."a.b"="x""#],
        ),
        (
            "a label condition without a mode or scope is an exact entry label",
            CloudQuery { label_conditions: vec![label("env", "", "", "prod")], ..Default::default() },
            vec![r#"labels.env="prod""#],
        ),
        (
            "labels OR-ed",
            CloudQuery {
                label_conditions: vec![
                    label("env", "entry", "exact", "prod"),
                    label("env", "entry", "exact", "staging"),
                ],
                label_combine_or: true,
                ..Default::default()
            },
            vec![r#"(labels.env="prod" OR labels.env="staging")"#],
        ),
        (
            "a label without a key or a value is skipped",
            CloudQuery {
                label_conditions: vec![label("", "entry", "exact", "x"), label("k", "entry", "exact", "")],
                ..Default::default()
            },
            vec![],
        ),
        (
            "text, severity and labels, in that order",
            CloudQuery {
                text_conditions: vec![text("contains", "x")],
                min_severity: Some(500),
                label_conditions: vec![label("env", "entry", "exact", "prod")],
                ..Default::default()
            },
            vec![r#"textPayload:"x""#, "severity>=ERROR", r#"labels.env="prod""#],
        ),
    ];
    for (name, query, want) in cases {
        let got = query.clauses();
        assert_eq!(got, want, "{name}: {got:?}, want {want:?}");
        let empty = query.is_empty();
        assert_eq!(empty, want.is_empty(), "{name}: isEmpty = {empty}");
    }
    assert!(new_cloud_query().is_empty() && CloudQuery::default().is_empty(), "an empty query isn't empty");
}

#[test]
fn build_cloud_filter_test() {
    let q = CloudQuery {
        text_conditions: vec![text("contains", "x")],
        text_combine_or: true,
        min_severity: Some(500),
        ..Default::default()
    };
    let time_clause = r#"timestamp>="2024-06-26T10:00:00.000Z""#;
    let cases = [
        (
            "logName, time and query",
            build_filter("projects/p/logs/stdout", time_clause, &q, ""),
            r#"logName="projects/p/logs/stdout" AND timestamp>="2024-06-26T10:00:00.000Z" AND textPayload:"x" AND severity>=ERROR"#,
        ),
        ("nothing", build_filter("", "", &new_cloud_query(), ""), ""),
        (
            "only a logName",
            build_filter("projects/p/logs/stdout", "", &new_cloud_query(), ""),
            r#"logName="projects/p/logs/stdout""#,
        ),
        (
            "a raw filter replaces logName and query",
            build_filter(
                "projects/p/logs/stdout",
                time_clause,
                &q,
                r#"resource.type="k8s_container" OR severity>=ERROR"#,
            ),
            r#"(resource.type="k8s_container" OR severity>=ERROR) AND timestamp>="2024-06-26T10:00:00.000Z""#,
        ),
        ("a raw filter without a time", build_filter("", "", &q, "severity>=ERROR"), "(severity>=ERROR)"),
        (
            "a blank raw filter is none",
            build_filter("", "", &q, " \n "),
            r#"textPayload:"x" AND severity>=ERROR"#,
        ),
    ];
    for (name, got, want) in cases {
        assert_eq!(got, want, "{name}: {got}, want {want}");
    }

    let now = go_time::unix(1_000_000, 0);
    let mut cfg = CloudStreamConfig {
        project_id: "p".to_string(),
        log_name: "projects/p/logs/stdout".to_string(),
        query: q,
        time_range: CloudTimeRange { minutes: 15, ..Default::default() },
        ..Default::default()
    };
    let (got, want) = (
        build_cloud_filter(&cfg, now),
        r#"logName="projects/p/logs/stdout" AND timestamp>="1970-01-12T13:31:40.000Z" AND textPayload:"x" AND severity>=ERROR"#,
    );
    assert_eq!(got, want, "live filter = {got}, want {want}");
    cfg.time_range = CloudTimeRange {
        minutes: 0,
        start: go_time::unix(1_000_000, 0),
        end: go_time::unix(1_000_100, 500_000_000),
    };
    cfg.raw_filter = "severity>=ERROR".to_string();
    let (got, want) = (
        build_cloud_filter(&cfg, now),
        r#"(severity>=ERROR) AND timestamp>="1970-01-12T13:46:40.000Z" AND timestamp<="1970-01-12T13:48:20.500Z""#,
    );
    assert_eq!(got, want, "absolute raw filter = {got}, want {want}");
    let (got, want) = (cloud_filter_without_time(&cfg), "(severity>=ERROR)");
    assert_eq!(got, want, "filter without time = {got}, want {want}");
    let (got, want) = (
        cloud_console_url(&cfg),
        "https://console.cloud.google.com/logs/query;query=%28severity%3E%3DERROR%29?project=p",
    );
    assert_eq!(got, want, "console URL = {got}, want {want}");
}

#[test]
fn cloud_log_names() {
    let full_cases = [
        ("p", "stdout", "projects/p/logs/stdout"),
        ("p", "run.googleapis.com/stdout", "projects/p/logs/run.googleapis.com%2Fstdout"),
        ("p", "projects/other/logs/x", "projects/other/logs/x"),
        ("p", "a b~c_d-é", "projects/p/logs/a%20b~c_d-%C3%A9"),
    ];
    for (project, short, want) in full_cases {
        let got = cloud_log_name_full(project, short);
        assert_eq!(got, want, "full({project:?}, {short:?}) = {got:?}, want {want:?}");
    }
    let id_cases = [
        ("projects/p/logs/run.googleapis.com%2Fstdout", "run.googleapis.com/stdout"),
        ("stdout", "stdout"),
        ("projects/p/logs/bad%zz", "bad%zz"),
        ("projects/p/logs/", ""),
    ];
    for (full, want) in id_cases {
        let got = cloud_log_id(full);
        assert_eq!(got, want, "id({full:?}) = {got:?}, want {want:?}");
    }
}

/// The severity, time range and label cases of CloudLoggingCoreTests.
#[test]
fn cloud_severity() {
    let cases = [
        (0, "DEFAULT", "·", "Default"),
        (100, "DEBUG", "D", "Debug"),
        (200, "INFO", "I", "Info"),
        (300, "NOTICE", "N", "Notice"),
        (400, "WARNING", "W", "Warning"),
        (500, "ERROR", "E", "Error"),
        (600, "CRITICAL", "C", "Critical"),
        (700, "ALERT", "A", "Alert"),
        (800, "EMERGENCY", "!", "Emergency"),
        (250, "DEFAULT", "·", "Default"),
        (-1, "DEFAULT", "·", "Default"),
    ];
    for (sev, name, short, title) in cases {
        assert!(
            severity_name(sev) == name && severity_short(sev) == short && severity_title(sev) == title,
            "{sev}: {} {} {}",
            severity_name(sev),
            severity_short(sev),
            severity_title(sev)
        );
    }
    assert_eq!(
        CLOUD_SEVERITIES,
        &[0, 100, 200, 300, 400, 500, 600, 700, 800],
        "cloudSeverities = {CLOUD_SEVERITIES:?}"
    );
    let parse = [("ERROR", 500), ("warning", 400), ("", 0), ("bogus", 0), ("DEFAULT", 0), ("Emergency", 800)];
    for (name, want) in parse {
        let got = severity_from_name(name);
        assert_eq!(got, want, "severityFromName({name:?}) = {got}, want {want}");
    }
}

#[test]
fn cloud_time_range() {
    let now = go_time::unix(1_000_000, 0);
    let last = CloudTimeRange { minutes: 15, ..Default::default() };
    let between =
        CloudTimeRange { minutes: 0, start: go_time::unix(1_000_000, 0), end: go_time::unix(1_000_100, 0) };
    assert!(last.is_live() && !between.is_live(), "isLive is wrong");
    let got = last.start(now).timestamp();
    assert_eq!(got, 1_000_000 - 900, "start = {got}");
    let got = between.start(now);
    assert_eq!(got, between.start, "start of an absolute range = {got:?}");
    let (got, want) = (last.clause(now), r#"timestamp>="1970-01-12T13:31:40.000Z""#);
    assert_eq!(got, want, "clause = {got}, want {want}");
    let (got, want) = (
        between.clause(now),
        r#"timestamp>="1970-01-12T13:46:40.000Z" AND timestamp<="1970-01-12T13:48:20.000Z""#,
    );
    assert_eq!(got, want, "clause = {got}, want {want}");
    let minutes = |m: i64| CloudTimeRange { minutes: m, ..Default::default() };
    let labels = [
        (minutes(5), "Last 5m"),
        (minutes(15), "Last 15m"),
        (minutes(60), "Last 1h"),
        (minutes(120), "Last 2h"),
        (minutes(360), "Last 6h"),
        (minutes(1440), "Last 24h"),
        (minutes(2880), "Last 2d"),
        (minutes(10080), "Last 7d"),
        (minutes(90), "Last 90m"),
        (between.clone(), "Custom range"),
        (CloudTimeRange::default(), "Last 15m"),
    ];
    for (r, want) in labels {
        let got = r.label();
        assert_eq!(got, want, "label({r:?}) = {got:?}, want {want:?}");
    }
}

#[test]
fn label_keys() {
    let labels = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    };
    let entries = vec![
        CloudEntry { labels: labels(&[("env", "prod"), ("v", "1")]), ..Default::default() },
        CloudEntry { labels: labels(&[("env", "prod"), ("region", "eu")]), ..Default::default() },
    ];
    let got = detect_label_keys(&entries);
    assert_eq!(got, vec!["env", "region", "v"], "detected = {got:?}");
    let strings = |s: &[&str]| -> Vec<String> { s.iter().map(|x| x.to_string()).collect() };
    let (merged, changed) = merge_label_keys(&strings(&["env"]), &strings(&["env", "region"]));
    assert!(changed && merged == vec!["env", "region"], "merge = {merged:?} {changed}");
    let (merged, changed) = merge_label_keys(&strings(&["env", "region"]), &strings(&["env"]));
    assert!(!changed && merged == vec!["env", "region"], "merge = {merged:?} {changed}");

    // CloudLabelOrderingTests.
    #[allow(clippy::type_complexity)]
    let cases: [(&str, &[&str], &[&str], &[&str]); 5] = [
        (
            "favorites first, both sorted",
            &["region", "env", "user_id", "version"],
            &["user_id", "env"],
            &["env", "user_id", "region", "version"],
        ),
        ("no favorites", &["b", "a", "c"], &[], &["a", "b", "c"]),
        ("a stale favorite is dropped", &["env"], &["env", "gone"], &["env"]),
        ("all favorites", &["z", "a"], &["z", "a"], &["a", "z"]),
        ("nothing detected", &[], &["a"], &[]),
    ];
    for (name, keys, favorites, want) in cases {
        let got = ordered_label_keys(&strings(keys), &strings(favorites));
        assert_eq!(got, want, "{name}: {got:?}, want {want:?}");
    }
}

/// console_url is CloudConsoleURLTests.
#[test]
fn console_url() {
    let built = build_console_url("my-proj", r#"textPayload:"foo" AND severity>=ERROR"#);
    let want = "https://console.cloud.google.com/logs/query;query=textPayload%3A%22foo%22%20AND%20severity%3E%3DERROR?project=my-proj";
    assert_eq!(built, want, "built {built}, want {want}");
    let (got, want) = (build_console_url("p", ""), "https://console.cloud.google.com/logs/query?project=p");
    assert_eq!(got, want, "empty filter: {got}, want {want}");
    let (got, want) =
        (build_console_url("a b", " \n"), "https://console.cloud.google.com/logs/query?project=a%20b");
    assert_eq!(got, want, "blank filter: {got}, want {want}");

    let filter = r#"logName="projects/p/logs/stdout" AND textPayload:"boom" AND severity>=ERROR"#;
    let (project, query) = parse_console_url(&build_console_url("p", filter));
    assert!(project == "p" && query == filter, "round trip = {project:?} {query:?}");

    let cases = [
        (
            "a realistic URL",
            "https://console.cloud.google.com/logs/query;query=severity%3E%3DERROR;timeRange=PT1H?project=demo-prod-42&hl=en",
            "demo-prod-42",
            "severity>=ERROR",
        ),
        ("no query", "https://console.cloud.google.com/logs/query?project=p", "p", ""),
        (
            "an ordinary query parameter",
            "https://console.cloud.google.com/logs/query?query=severity%3DERROR&project=p",
            "p",
            "severity=ERROR",
        ),
        ("the first ordinary query parameter wins", "https://x/logs?query=a&query=b", "", "a"),
        (
            "the matrix parameter wins",
            "https://console.cloud.google.com/logs/query;query=a?query=b&project=p",
            "p",
            "a",
        ),
        ("no project", "https://console.cloud.google.com/logs/query;query=a", "", "a"),
        ("a value that can't be decoded", "https://console.cloud.google.com/logs/query?project=%zz", "", ""),
        ("empty values", "https://console.cloud.google.com/logs/query;query=?project=&x", "", ""),
        ("not a URL", "", "", ""),
    ];
    for (name, url, want_project, want_query) in cases {
        let (project, query) = parse_console_url(url);
        assert!(
            project == want_project && query == want_query,
            "{name}: {project:?} {query:?}, want {want_project:?} {want_query:?}"
        );
    }
    assert!(
        looks_like_console_url("https://console.cloud.google.com/logs/query;query=x")
            && !looks_like_console_url("https://example.com"),
        "looksLikeConsoleURL is wrong"
    );
}

#[test]
fn cloud_subtitle_and_forks() {
    let sev = 500;
    let base = new_cloud_stream_config("p");
    let mut with_log = base.clone();
    with_log.log_name = "projects/p/logs/run.googleapis.com%2Fstdout".to_string();
    let mut filtered = with_log.clone();
    filtered.query.min_severity = Some(sev);
    let mut raw = filtered.clone();
    raw.raw_filter = "severity>=ERROR".to_string();
    let subtitles = [
        ("all logs", &base, false, "Prod · Last 15m"),
        ("a log name", &with_log, false, "Prod · run.googleapis.com/stdout · Last 15m"),
        ("a query", &filtered, false, "Prod · run.googleapis.com/stdout · Last 15m · filtered"),
        ("SQL mode", &filtered, true, "Prod · run.googleapis.com/stdout · Last 15m · SQL"),
        ("a raw filter", &raw, false, "Prod · URL filter · Last 15m"),
    ];
    for (name, cfg, sql, want) in subtitles {
        let got = cloud_subtitle("Prod", cfg, sql);
        assert_eq!(got, want, "{name}: {got:?}, want {want:?}");
    }

    let mut q = new_cloud_query();
    q.label_conditions =
        vec![label("user_id", "entry", "contains", "4"), label("zone", "resource", "exact", "us")];
    let one = q.with_label_filter("entry", "user_id", "42");
    let got = one.clauses();
    assert_eq!(
        got,
        vec![r#"(resource.labels.zone="us" AND labels.user_id="42")"#],
        "withLabelFilter = {got:?}"
    );
    let or = one.or_label_filter("entry", "user_id", "43");
    let got = or.clauses();
    assert_eq!(
        got,
        vec![r#"(resource.labels.zone="us" OR labels.user_id="42" OR labels.user_id="43")"#],
        "orLabelFilter = {got:?}"
    );
    assert!(
        q.label_conditions.len() == 2 && one.label_conditions.len() == 2 && !one.label_combine_or,
        "a derived query changed the one it came from"
    );
    let got = q.with_severity_filter(600).clauses()[0].clone();
    assert_eq!(got, "severity=CRITICAL", "withSeverityFilter = {got:?}");

    let fork = fork_adding_label(&filtered, "entry", "user_id", "42");
    assert!(
        fork.name == "user_id=42"
            && fork.raw_filter.is_empty()
            && fork.query.clauses() == vec!["severity>=ERROR", r#"labels.user_id="42""#],
        "fork = {fork:?}"
    );
    let fork = fork_adding_label(&raw, "resource", "a.b", "x");
    assert!(
        fork.raw_filter == r#"(severity>=ERROR) AND resource.labels."a.b"="x""#
            && fork.query.is_empty()
            && fork.query.text_combine_or,
        "fork of a raw filter = {fork:?}"
    );
    let fork = fork_adding_label(&base, "entry", "request_identifier", "0123456789abcdef");
    assert_eq!(fork.name, "request_identifier=012345678…", "long fork name = {:?}", fork.name);
    let fork = fork_adding_severity(&filtered, 400);
    assert!(fork.name == "Warning" && fork.query.severity_set == vec![400], "severity fork = {fork:?}");
    let fork = fork_adding_severity(&raw, 400);
    assert!(
        fork.raw_filter == "(severity>=ERROR) AND severity=WARNING" && fork.name == "Warning",
        "severity fork of a raw filter = {fork:?}"
    );
}

#[test]
fn cloud_sql_texts() {
    let names = ["Recent 1000", "Errors only", "One log per unique label", "Flow window (START…END)"];
    assert_eq!(
        BUILTIN_SQL_TEMPLATES.len(),
        names.len(),
        "{} built-in templates",
        BUILTIN_SQL_TEMPLATES.len()
    );
    for (i, tpl) in BUILTIN_SQL_TEMPLATES.iter().enumerate() {
        assert!(tpl.name == names[i] && tpl.id.is_empty(), "template {i} = {:?} (id {:?})", tpl.name, tpl.id);
        assert!(
            sql_is_read_only(&tpl.sql) && tpl.sql.ends_with(';') && tpl.sql.contains("insert_id"),
            "template {:?} is not a runnable list query",
            tpl.name
        );
    }
    assert!(
        CLOUD_SQL_FLOW_WINDOW
            .contains("SELECT '', last_start, NULL, 'NOTICE', '──────────  window  ──────────', 1\n"),
        "the flow window's divider row changed"
    );

    let mut cfg = new_cloud_stream_config("p");
    let want = format!(
        "{}{}{}",
        "-- Level 1 (Cloud Logging filter, fetched live): (all logs)\n",
        "-- Level 2 (SQL filter): keep `insert_id`; the matching rows show in the list, in this order.\n",
        CLOUD_SQL_RECENT
    );
    let got = generated_cloud_sql(&cfg);
    assert_eq!(got, want, "generated SQL:\n{got}\nwant:\n{want}");
    cfg.log_name = "projects/p/logs/stdout".to_string();
    let got = generated_cloud_sql(&cfg);
    assert!(
        got.starts_with(
            "-- Level 1 (Cloud Logging filter, fetched live): logName=\"projects/p/logs/stdout\"\n"
        ),
        "generated SQL:\n{got}"
    );

    let read_only = [
        ("SELECT 1", true),
        ("  \n with x as (select 1) select * from x", true),
        ("PRAGMA table_info(log_entry)", true),
        ("explain select 1", true),
        ("-- a comment\n/* and a block */ SELECT 1", true),
        ("DELETE FROM log_entry", false),
        ("-- SELECT\nDROP TABLE log_entry", false),
        ("-- only a comment", false),
        ("/* never closed SELECT 1", false),
        ("", false),
    ];
    for (sql, want) in read_only {
        let got = sql_is_read_only(sql);
        assert_eq!(got, want, "sqlIsReadOnly({sql:?}) = {got}");
    }
    let problems = [
        ("SELECT 1", false, "No data captured yet — start the session first."),
        (
            "DELETE FROM log_entry",
            true,
            "Only read-only queries are allowed (SELECT / WITH / PRAGMA / EXPLAIN).",
        ),
        ("SELECT 1", true, ""),
    ];
    for (sql, has_data, want) in problems {
        let got = sql_run_problem(sql, has_data);
        assert_eq!(got, want, "sqlRunProblem({sql:?}, {has_data}) = {got:?}");
    }
}

fn seq_entries(seqs: &[u64]) -> Vec<CloudEntry> {
    seqs.iter().map(|&seq| CloudEntry { seq, ..Default::default() }).collect()
}

fn feed_seqs(f: &CloudFeed) -> Vec<u64> {
    f.entries().iter().map(|e| e.seq).collect()
}

#[track_caller]
fn want_seqs(f: &CloudFeed, want: &[u64]) {
    let got = feed_seqs(f);
    assert_eq!(got, want, "entries = {got:?}, want {want:?}");
}

#[test]
fn cloud_feed_seq_dedupe() {
    let mut f = new_cloud_feed(100);
    let got = f.apply(Vec::new());
    assert_eq!(got, 0, "an empty batch added {got}");
    let got = f.apply(seq_entries(&[10, 18]));
    assert_eq!(got, 2, "added {got}");
    // A batch overlapping what was delivered adds only the newer entries.
    let got = f.apply(seq_entries(&[10, 18, 26]));
    assert_eq!(got, 1, "added {got}");
    let got = f.apply(seq_entries(&[18, 26]));
    assert_eq!(got, 0, "a replayed batch added {got}");
    // Within one batch too.
    let got = f.apply(seq_entries(&[34, 34, 30, 42]));
    assert_eq!(got, 2, "added {got}");
    want_seqs(&f, &[10, 18, 26, 34, 42]);
}

#[test]
fn cloud_feed_resync() {
    let mut f = new_cloud_feed(100);
    f.apply(seq_entries(&[1, 2]));

    // events.dropped: the batch that arrives before the range is held and delivered once, after.
    let (after, has) = f.begin_resync();
    assert!(after == 2 && has, "beginResync = {after} {has}");
    let got = f.apply(seq_entries(&[5, 6]));
    assert_eq!(got, 0, "a held batch added {got}");
    want_seqs(&f, &[1, 2]);
    // The range overlaps the held batch.
    let got = f.finish_resync(seq_entries(&[3, 4, 5]));
    assert_eq!(got, 4, "finishResync added {got}");
    want_seqs(&f, &[1, 2, 3, 4, 5, 6]);
    // Live batches flow again.
    let got = f.apply(seq_entries(&[7]));
    assert_eq!(got, 1, "added {got}");

    // A failed range still releases what was held.
    f.begin_resync();
    f.apply(seq_entries(&[8]));
    let got = f.finish_resync(Vec::new());
    assert_eq!(got, 1, "finishResync after a failed call added {got}");
    want_seqs(&f, &[1, 2, 3, 4, 5, 6, 7, 8]);
}

#[test]
fn cloud_feed_second_drop_during_resync() {
    let mut f = new_cloud_feed(100);
    f.apply(seq_entries(&[1]));
    f.begin_resync();
    f.apply(seq_entries(&[4]));
    // A second drop: batches stay held until both ranges are in.
    let (after, has) = f.begin_resync();
    assert!(after == 1 && has, "second beginResync = {after} {has}");
    f.apply(seq_entries(&[7]));
    let got = f.finish_resync(seq_entries(&[2, 3]));
    assert_eq!(got, 2, "first finishResync added {got}");
    want_seqs(&f, &[1, 2, 3]);
    let got = f.apply(seq_entries(&[8]));
    assert_eq!(got, 0, "a batch between the two ranges added {got}");
    // The second range covers the first one's entries and the second gap.
    let got = f.finish_resync(seq_entries(&[2, 3, 4, 5, 6]));
    assert_eq!(got, 5, "second finishResync added {got}");
    want_seqs(&f, &[1, 2, 3, 4, 5, 6, 7, 8]);
    let got = f.apply(seq_entries(&[9]));
    assert_eq!(got, 1, "added {got} after the resync");
}

/// The backfill after an open is the same pair: with nothing delivered yet it asks for the
/// whole replay, and a live batch that races it is not lost and doesn't hide the replay.
#[test]
fn cloud_feed_first_backfill() {
    let mut f = new_cloud_feed(100);
    assert!(!f.opened(false), "a first open restarted the feed");
    let (after, has) = f.begin_resync();
    assert!(!has && after == 0, "beginResync = {after} {has}");
    f.apply(seq_entries(&[30]));
    let got = f.finish_resync(seq_entries(&[10, 20, 30]));
    assert_eq!(got, 3, "added {got}");
    want_seqs(&f, &[10, 20, 30]);
    // finishResync without a beginResync just delivers.
    let got = f.finish_resync(seq_entries(&[30, 40]));
    assert_eq!(got, 1, "added {got}");
    let got = f.apply(seq_entries(&[50]));
    assert_eq!(got, 1, "added {got}");
}

#[test]
fn cloud_feed_prepend() {
    let mut f = new_cloud_feed(100);
    f.apply(seq_entries(&[100, 108]));
    let got = f.prepend(seq_entries(&[76, 84, 92]));
    assert_eq!(got, 3, "prepended {got}");
    want_seqs(&f, &[76, 84, 92, 100, 108]);
    // A page that repeats loaded entries, or itself, adds only the new ones.
    let got = f.prepend(seq_entries(&[60, 68, 68, 76, 84]));
    assert_eq!(got, 2, "prepended {got}");
    want_seqs(&f, &[60, 68, 76, 84, 92, 100, 108]);
    let got = f.prepend(seq_entries(&[60, 68]));
    assert_eq!(got, 0, "a repeated page prepended {got}");
    let got = f.prepend(Vec::new());
    assert_eq!(got, 0, "an empty page prepended {got}");
    // An older page doesn't move lastSeq: the next live entry is still accepted, an old one not.
    let got = f.apply(seq_entries(&[92, 116]));
    assert_eq!(got, 1, "added {got}");
    // An older page is not held by a resync.
    f.begin_resync();
    let got = f.prepend(seq_entries(&[52]));
    assert_eq!(got, 1, "prepended {got} during a resync");
    f.finish_resync(Vec::new());
    want_seqs(&f, &[52, 60, 68, 76, 84, 92, 100, 108, 116]);
}

#[test]
fn cloud_feed_reset_and_restart() {
    let mut f = new_cloud_feed(3);
    f.apply(seq_entries(&[1, 2, 3, 4]));
    assert_eq!(f.dropped(), 1, "dropped = {}", f.dropped());

    // reset keeps lastSeq: a range that races the clear can't bring the cleared entries back.
    f.reset();
    assert!(
        f.entries().is_empty() && f.dropped() == 0,
        "after reset: {:?}, dropped {}",
        feed_seqs(&f),
        f.dropped()
    );
    let (after, has) = f.begin_resync();
    assert!(after == 4 && has, "beginResync after reset = {after} {has}");
    let got = f.finish_resync(seq_entries(&[2, 3, 4]));
    assert_eq!(got, 0, "a stale range added {got}");
    let got = f.apply(seq_entries(&[4, 5]));
    assert_eq!(got, 1, "added {got}");
    want_seqs(&f, &[5]);

    // An open that attached to the session changes nothing.
    assert!(!f.opened(true), "an attach restarted the feed");
    want_seqs(&f, &[5]);

    // The daemon recreated the session: seqs start over, so lastSeq is forgotten.
    f.begin_resync();
    f.apply(seq_entries(&[6]));
    assert!(f.opened(false), "a recreated session didn't restart the feed");
    assert!(f.entries().is_empty(), "after restart: {:?}", feed_seqs(&f));
    let (after, has) = f.begin_resync();
    assert!(!has && after == 0, "beginResync after restart = {after} {has}");
    f.finish_resync(Vec::new());
    // The batch held from the old session is gone; the first resync is still to finish.
    let got = f.finish_resync(seq_entries(&[1, 2]));
    assert_eq!(got, 2, "added {got}");
    want_seqs(&f, &[1, 2]);
    // A second open of the new session, with nothing lost, is not a restart.
    assert!(!f.opened(true), "restarted twice");

    // A view cleared before the daemon restarted still restarts: its lastSeq is from the old
    // session.
    f.reset();
    assert!(f.opened(false), "a cleared feed kept the old session's lastSeq");
    let got = f.apply(seq_entries(&[1]));
    assert_eq!(got, 1, "added {got}");

    let mut g = new_cloud_feed(10);
    g.apply(seq_entries(&[5]));
    g.restart();
    let got = g.apply(seq_entries(&[1]));
    assert_eq!(got, 1, "after restart added {got}");
}

#[test]
fn cloud_feed_cap() {
    let mut f = new_cloud_feed(3);
    let got = f.apply(seq_entries(&[1, 2]));
    assert!(got == 2 && f.dropped() == 0, "added {got}, dropped {}", f.dropped());
    let got = f.apply(seq_entries(&[3, 4, 5]));
    assert_eq!(got, 3, "added {got}");
    want_seqs(&f, &[3, 4, 5]);
    assert_eq!(f.dropped(), 2, "dropped = {}", f.dropped());
    // A batch larger than the limit keeps its newest entries.
    f.apply(seq_entries(&[6, 7, 8, 9, 10]));
    want_seqs(&f, &[8, 9, 10]);
    assert_eq!(f.dropped(), 7, "dropped = {}", f.dropped());
    // An older page is kept whole until the next live batch trims the front.
    f.prepend(seq_entries(&[6, 7]));
    want_seqs(&f, &[6, 7, 8, 9, 10]);
    assert_eq!(f.dropped(), 7, "dropped = {}", f.dropped());
    f.apply(seq_entries(&[11]));
    want_seqs(&f, &[9, 10, 11]);
    assert_eq!(f.dropped(), 10, "dropped = {}", f.dropped());
    // A range delivered by a resync is trimmed the same way.
    f.begin_resync();
    f.finish_resync(seq_entries(&[12, 13]));
    want_seqs(&f, &[11, 12, 13]);
    f.reset();
    assert_eq!(f.dropped(), 0, "dropped after reset = {}", f.dropped());
    assert_eq!(
        new_cloud_feed(0).limit,
        CLOUD_FEED_DEFAULT_LIMIT,
        "a feed without a limit doesn't take the app's"
    );
}

#[test]
fn search_cloud_entries_test() {
    let entries = vec![
        CloudEntry {
            seq: 1,
            message: "Login OK user=42".to_string(),
            log_id: "stdout".to_string(),
            severity: 200,
            ..Default::default()
        },
        CloudEntry {
            seq: 2,
            message: "boom".to_string(),
            log_id: "run.googleapis.com/requests".to_string(),
            severity: 500,
            ..Default::default()
        },
        CloudEntry {
            seq: 3,
            message: "quiet".to_string(),
            log_id: "stderr".to_string(),
            severity: 0,
            labels: BTreeMap::from([("User_ID".to_string(), "Alice".to_string())]),
            ..Default::default()
        },
        CloudEntry {
            seq: 4,
            message: "raw only".to_string(),
            raw: "needle".to_string(),
            resource_labels: BTreeMap::from([("zone".to_string(), "needle".to_string())]),
            trace: "needle".to_string(),
            ..Default::default()
        },
    ];
    let cases: [(&str, &[i64]); 11] = [
        ("", &[0, 1, 2, 3]),
        ("login", &[0]),
        ("LOGIN ok", &[0]),
        ("REQUESTS", &[1]),
        ("std", &[0, 2]),
        ("error", &[1]),
        ("default", &[2, 3]),
        ("user_id", &[2]),
        ("alice", &[2]),
        // Raw JSON, resource labels and the trace are not searched.
        ("needle", &[]),
        ("nothing matches this", &[]),
    ];
    for (query, want) in cases {
        let got = search_cloud_entries(&entries, query);
        assert_eq!(got, want, "search {query:?} = {got:?}, want {want:?}");
        for (i, e) in entries.iter().enumerate() {
            let got = cloud_entry_matches(e, query);
            assert_eq!(got, contains_int(want, i as i64), "cloudEntryMatches({i}, {query:?}) = {got}");
        }
    }
    let got = cloud_export_text(&[
        CloudEntry { raw: "{a}".to_string(), ..Default::default() },
        CloudEntry { raw: "{b}".to_string(), ..Default::default() },
    ]);
    assert_eq!(got, "{a}\n{b}", "export = {got:?}");
}

fn contains_int(list: &[i64], n: i64) -> bool {
    list.contains(&n)
}

/// sql_rows builds a result's rows the way the Go tests write them: each cell a string, or None
/// for SQL NULL (Go's nil). Rows may differ in length; any slice-like row works:
/// `sql_rows(&[[Some("t"), Some("x")]])`, `sql_rows(&[vec![Some("8")], vec![None]])`, or a built
/// `Vec<Vec<Option<String>>>` as `sql_rows(&rows)`.
pub fn sql_rows<R: AsRef<[Option<S>]>, S: AsRef<str>>(rows: &[R]) -> Vec<Vec<Option<String>>> {
    rows.iter()
        .map(|row| row.as_ref().iter().map(|cell| cell.as_ref().map(|s| s.as_ref().to_string())).collect())
        .collect()
}

fn ring_entry(seq: u64, insert_id: &str) -> CloudEntry {
    CloudEntry {
        seq,
        insert_id: insert_id.to_string(),
        severity: 200,
        log_id: "x".to_string(),
        message: "m".to_string(),
        ..Default::default()
    }
}

/// map_sql_rows_test is CloudSqlMappingTests.
#[test]
fn map_sql_rows_test() {
    let strings = |s: &[&str]| -> Vec<String> { s.iter().map(|x| x.to_string()).collect() };
    let columns = strings(&["insert_id", "seq", "time", "severity_name", "text_payload", "is_marker"]);

    let cols = find_sql_columns(&columns);
    assert_eq!(cols, SqlColumns { id: 0, seq: 1, message: 4, severity: 3, marker: 5 }, "columns = {cols:?}");
    assert!(
        cols.is_marker(&sql_rows(&[[Some(""), Some("2"), None, Some("NOTICE"), Some("x"), Some("1")]])[0])
            && !cols
                .is_marker(&sql_rows(&[[Some("b"), Some("2"), None, Some("INFO"), Some("x"), Some("0")]])[0]),
        "isMarker is wrong"
    );
    let got = find_sql_columns(&strings(&["Message", "SEQ", "Marker"]));
    assert_eq!(
        got,
        SqlColumns { id: -1, seq: 1, message: 0, severity: -1, marker: 2 },
        "columns by other names = {got:?}"
    );

    // Two flow windows with a divider before each.
    let ring = vec![
        ring_entry(2, "b"),
        ring_entry(3, "c"),
        ring_entry(4, "d"),
        ring_entry(7, "g"),
        ring_entry(8, "h"),
    ];
    let result = DbResultSet {
        columns: columns.clone(),
        rows: sql_rows(&[
            [Some(""), Some("2"), None, Some("NOTICE"), Some("----- window -----"), Some("1")],
            [Some("b"), Some("2"), None, Some("INFO"), Some("flow START checkout"), Some("0")],
            [Some("c"), Some("3"), None, Some("INFO"), Some("validating cart"), Some("0")],
            [Some("d"), Some("4"), None, Some("INFO"), Some("charging card"), Some("0")],
            [Some(""), Some("7"), None, Some("NOTICE"), Some("----- window -----"), Some("1")],
            [Some("g"), Some("7"), None, Some("INFO"), Some("flow START login"), Some("0")],
            [Some("h"), Some("8"), None, Some("INFO"), Some("check password"), Some("0")],
        ]),
    };
    let (rows, problem) = map_sql_rows(&result, &ring);
    assert!(problem.is_empty() && rows.len() == 7, "{} rows, problem {problem:?}", rows.len());
    assert!(
        rows[0].marker
            && rows[0].entry.is_none()
            && rows[0].text == "----- window -----"
            && rows[0].severity == 300,
        "row 0 = {:?}",
        rows[0]
    );
    assert!(
        !rows[1].marker
            && rows[1].entry.as_ref().is_some_and(|e| e.insert_id == "b" && e.message == "m")
            && rows[1].text.is_empty()
            && rows[1].severity == 200,
        "row 1 = {:?}",
        rows[1]
    );
    assert!(
        rows[4].marker && !rows[5].marker && rows[5].entry.as_ref().is_some_and(|e| e.insert_id == "g"),
        "rows 4, 5 = {:?} {:?}",
        rows[4],
        rows[5]
    );
    let want = strings(&["", "2", "", "NOTICE", "----- window -----", "1"]);
    assert_eq!(rows[0].cells, want, "cells = {:?}", rows[0].cells);

    // A LIMIT is honoured exactly, in result order.
    let mut many = Vec::new();
    for i in 1..=25u64 {
        let c = char::from_u32('a' as u32 + i as u32).unwrap_or('?');
        many.push(ring_entry(i, &format!("id{c}")));
    }
    let (rows, _) = map_sql_rows(
        &DbResultSet {
            columns: columns.clone(),
            rows: sql_rows(&[
                [Some(many[24].insert_id.as_str()), Some("25"), None, Some("INFO"), Some("m"), Some("0")],
                [Some(many[23].insert_id.as_str()), Some("24"), None, Some("INFO"), Some("m"), Some("0")],
            ]),
        },
        &many,
    );
    let seq_of = |row: &SqlRow| row.entry.as_ref().map(|e| e.seq);
    assert!(
        rows.len() == 2 && seq_of(&rows[0]) == Some(25) && seq_of(&rows[1]) == Some(24),
        "limited rows = {rows:?}"
    );

    // A row that maps to nothing is a marker built from its own columns.
    let (rows, _) = map_sql_rows(
        &DbResultSet {
            columns: strings(&["insert_id", "seq", "severity_name", "text_payload"]),
            rows: sql_rows(&[[Some(""), Some("999"), Some("WARNING"), Some("orphan line")]]),
        },
        &[],
    );
    assert!(
        rows.len() == 1 && rows[0].marker && rows[0].text == "orphan line" && rows[0].severity == 400,
        "orphan row = {rows:?}"
    );

    // want: "e<seq>" for an entry row, "m:<text>" for a marker.
    #[allow(clippy::type_complexity)]
    let cases: Vec<(&str, Vec<String>, Vec<Vec<Option<String>>>, &str, Vec<&str>)> = vec![
        (
            "insert_id wins over seq",
            strings(&["insert_id", "seq"]),
            sql_rows(&[[Some("c"), Some("2")]]),
            "",
            vec!["e3"],
        ),
        (
            "seq when the insert_id is unknown",
            strings(&["insert_id", "seq"]),
            sql_rows(&[[Some("gone"), Some("4")]]),
            "",
            vec!["e4"],
        ),
        (
            "seq alone",
            strings(&["seq"]),
            sql_rows(&[[Some("8")], [Some("x")], [None]]),
            "",
            vec!["e8", "m:", "m:"],
        ),
        ("insert_id alone", strings(&["INSERT_ID"]), sql_rows(&[[Some("h")], [None]]), "", vec!["e8", "m:"]),
        (
            "an entry shows once",
            strings(&["insert_id"]),
            sql_rows(&[[Some("b")], [Some("b")], [Some("c")]]),
            "",
            vec!["e2", "e3"],
        ),
        (
            "a flagged row is a marker even when it maps",
            strings(&["insert_id", "message", "marker"]),
            sql_rows(&[[Some("b"), Some("div"), Some("YES")], [Some("b"), Some("x"), Some("no")]]),
            "",
            vec!["m:div", "e2"],
        ),
        (
            "a short row reads as missing",
            strings(&["seq", "text_payload", "is_marker"]),
            sql_rows(&[vec![Some("3")], vec![]]),
            "",
            vec!["e3", "m:"],
        ),
        (
            "the search filters entries and markers",
            strings(&["insert_id", "text_payload", "severity_name"]),
            sql_rows(&[
                [Some("b"), Some("ignored"), Some("ERROR")],
                [Some(""), Some("window"), Some("NOTICE")],
                [Some(""), Some("other"), Some("ERROR")],
            ]),
            "window",
            vec!["m:window"],
        ),
        (
            "the search sees a marker's severity",
            strings(&["insert_id", "text_payload", "severity_name"]),
            sql_rows(&[[Some("b"), Some("x"), None], [Some(""), Some("window"), Some("notice")]]),
            "NOTICE",
            vec!["m:window"],
        ),
    ];
    for (name, columns, rows, search, want) in cases {
        let (rows, problem) = map_sql_rows_matching(&DbResultSet { columns, rows }, &ring, search);
        let mut got = Vec::new();
        for row in &rows {
            if row.marker {
                got.push(format!("m:{}", row.text));
            } else {
                let seq = row.entry.as_ref().map_or(0, |e| e.seq);
                got.push(format!("e{}", char::from_u32('0' as u32 + seq as u32).unwrap_or('?')));
            }
        }
        assert!(problem.is_empty() && got == want, "{name}: {got:?} (problem {problem:?}), want {want:?}");
    }

    // A result with neither column can't drive the list.
    let (rows, problem) = map_sql_rows(
        &DbResultSet {
            columns: strings(&["time", "text_payload"]),
            rows: sql_rows(&[[Some("t"), Some("x")]]),
        },
        &ring,
    );
    assert!(
        rows.is_empty()
            && problem
                == "Your SQL must SELECT an `insert_id` (or `seq`) column so the matching logs can be shown — e.g. SELECT insert_id, … FROM log_entry …",
        "unmappable result: {rows:?}, {problem:?}"
    );

    // The daemon's result for the wire entry: one captured row and one that maps to nothing.
    let wire = must_decode::<DbResultSet>(WIRE_CLOUD_SQL_RESULT);
    let entry = must_decode::<CloudEntry>(WIRE_CLOUD_ENTRY);
    let (rows, problem) = map_sql_rows(&wire, &[entry]);
    assert!(
        problem.is_empty()
            && rows.len() == 2
            && rows[0].entry.as_ref().is_some_and(|e| e.seq == 1 << 40 && e.message == "login ok user=42"),
        "wire result: {rows:?}, {problem:?}"
    );
    assert!(
        rows[1].marker
            && rows[1].text.is_empty()
            && rows[1].severity == 0
            && rows[1].cells == strings(&["", "2", "", "", "", ""]),
        "wire marker = {:?}",
        rows[1]
    );
}

// SQL mode shows the feed's own entries: a matched row and the visible list hold the feed's Rc,
// as Go keeps a pointer, so a broad query does not keep a second copy of every entry.
#[test]
fn sql_visible_entries_share_the_feed_payload() {
    let (vr, _calls) = test_cloud_viewer();
    let mut v = vr.borrow_mut();
    let big = "x".repeat(4096);
    let live: Vec<CloudEntry> = (1..=1000u64).map(|s| cloud_test_entry(s, 200, &big)).collect();
    let added = v.feed.apply(live);
    v.appended(added);
    v.mode = CloudMode::CloudModeSql;
    let seqs: Vec<Vec<Option<String>>> = (1..=1000u64).map(|s| vec![Some(s.to_string())]).collect();
    let result = DbResultSet { columns: vec!["seq".to_string()], rows: seqs };
    let (rows, _) = map_sql_rows_matching(&result, v.feed.entries(), "");
    assert!(
        rows.len() == 1000
            && rows.iter().zip(v.feed.entries()).all(|(r, e)| {
                r.text.is_empty() && r.entry.as_ref().is_some_and(|got| Rc::ptr_eq(got, e))
            }),
        "a matched SQL row copied its entry"
    );
    drop(rows);
    v.apply_sql_result(result);
    assert!(
        v.visible.len() == 1000
            && v.feed
                .entries()
                .iter()
                .zip(&v.visible)
                .all(|(a, b)| Rc::ptr_eq(a, b) && Rc::strong_count(a) == 2),
        "the SQL list copied an entry"
    );
    v.mode = CloudMode::CloudModeLogs;
    v.refilter();
    assert!(
        v.feed.entries().iter().zip(&v.visible).all(|(a, b)| Rc::ptr_eq(a, b) && Rc::strong_count(a) == 2),
        "leaving SQL mode kept a reference to an entry"
    );
}

#[test]
fn test_cloud_time_range_start_wraps_like_go_duration() {
    let now = utc(2026, 12, 2, 12, 0, 0, 0);
    let cases: [(i64, &str); 4] = [
        (153722867, r#"timestamp>="1734-08-23T12:13:00.000Z""#),
        (153722868, r#"timestamp>="2319-03-14T11:46:33.709Z""#),
        (1000000000, r#"timestamp>="1879-04-05T00:03:41.128Z""#),
        (9000000000000000000, r#"timestamp>="1963-06-05T18:10:56.983Z""#),
    ];
    for (minutes, want) in cases {
        let got = CloudTimeRange { minutes, ..Default::default() }.clause(now);
        assert_eq!(got, want, "minutes {minutes}");
    }
}

#[test]
fn test_cw_go_upper_uses_simple_mapping_for_ypogegrammeni() {
    assert_eq!(cw_go_upper("ᾳᾀῃῳ"), "ᾼᾈῌῼ");
    assert_eq!(cw_go_upper("ᾗᾧ"), "ᾟᾯ");
    assert_eq!(cw_go_upper("ß"), "ß");
}

#[test]
fn cloud_session_from_env_reads_invalid_utf8_as_go() {
    use std::os::unix::ffi::OsStrExt;
    // Go: os.Getenv + json.Unmarshal gives project "p1", name "a\u{FFFD}b" and opens the session.
    let raw = std::ffi::OsStr::from_bytes(b"{\"config\":{\"projectID\":\"p1\"},\"name\":\"a\xffb\"}");
    let spec = cloud_session_from_env(raw).expect("session spec");
    assert_eq!(spec.config.project_id, "p1");
    assert_eq!(spec.name, "a\u{FFFD}b");
    assert!(cloud_session_from_env(std::ffi::OsStr::new("")).is_none());
    assert!(cloud_session_from_env(std::ffi::OsStr::new(r#"{"config":{"projectID":""}}"#)).is_none());
}
