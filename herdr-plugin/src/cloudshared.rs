//! Port of cloudshared.go: what the Cloud Logging home and the session viewer share to open a
//! session.

use std::rc::Rc;

use serde::{Deserialize, Serialize};

use crate::*;

/// CLOUD_SESSION_ENV carries a session to open (a CloudSessionSpec as JSON) to the cloud pane a
/// new tab runs. Without it the pane shows the Cloud Logging home.
pub const CLOUD_SESSION_ENV: &str = "JACA_HERDR_CLOUD_SESSION";

/// CloudSessionSpec is a Cloud Logging session to open: what to stream, the tab's name, and
/// whether to start at once (the app opens a new session stopped, and a forked one running).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudSessionSpec {
    #[serde(rename = "config")]
    pub config: CloudStreamConfig,
    #[serde(rename = "name", skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(rename = "autoStart", skip_serializing_if = "is_false")]
    pub auto_start: bool,
}

/// is_false is omitempty for a bool.
fn is_false(b: &bool) -> bool {
    !*b
}

/// under_herdr reports whether the pane runs inside Herdr, where a session opens in its own tab.
pub fn under_herdr() -> bool {
    std::env::var_os("HERDR_BIN_PATH").is_some_and(|v| !v.is_empty())
        || std::env::var_os("HERDR_ENV").is_some_and(|v| !v.is_empty())
}

/// launch_cloud_session opens a session: in a new Herdr tab named after it, or, with no Herdr to
/// open one, in this pane (back returns from it). fail gets why a tab didn't open, and opened
/// (when not None) runs once one did.
///
/// The caller is borrowed while this runs, so fail and opened never run before it returns: they
/// run on the pane's loop (a spec that can't be encoded is reported there too). They reach their
/// owner through a Weak and `with_mut`.
pub fn launch_cloud_session(
    p: &Pane,
    spec: CloudSessionSpec,
    back: Option<Back>,
    fail: Rc<dyn Fn(AnyError)>,
    opened: Option<Rc<dyn Fn()>>,
) {
    if !under_herdr() {
        p.set_screen(new_cloud_session(p, spec, back));
        return;
    }
    let raw = match marshal(&spec) {
        Ok(raw) => raw,
        Err(err) => {
            p.post(move || fail(err));
            return;
        }
    };
    let mut name = spec.name.clone();
    if name.is_empty() {
        name = spec.config.project_id.clone();
    }
    let name = sanitize(&name); // a fork is named after a label value, which is the log's text
    p.go(
        move || open_tab("cloud", &format!("Jaca cloud - {name}"), &[format!("{CLOUD_SESSION_ENV}={raw}")]),
        move |r: Res<()>| match r {
            Err(e) => fail(e),
            Ok(()) => {
                if let Some(opened) = opened {
                    opened();
                }
            }
        },
    );
}
