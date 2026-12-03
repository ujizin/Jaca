//! Port of netmode.go.
//!
//! The network inspection mode, the capture chooser it decides, and the banner that installs
//! Jaca's certificate for a device proxy capture.

use std::rc::Rc;
use std::time::Duration;

use crate::*;

// The titles of the two modes, as in the app's Settings.
pub const AGENT_MODE_TITLE: &str = "Agent HTTPS debugging";
pub const MITM_MODE_TITLE: &str = "MITM HTTPS debugging";

// How long the calls that change a device may take: a mode switch stops captures and waits for
// their devices to be released, and a rooted install or a simulator reboot runs several commands.
pub const SET_MODE_TIMEOUT: Duration = Duration::from_secs(2 * 60);
pub const DEVICE_TIMEOUT: Duration = Duration::from_secs(3 * 60);

impl NetViewer {
    /// open_mode_menu is the M key: a menu of the two modes, on the current one.
    pub fn open_mode_menu(&mut self) {
        let mut menu = PopupMenu {
            x: 2,
            y: 2,
            items: vec![
                MenuItem {
                    label: AGENT_MODE_TITLE.to_string(),
                    act: Some(Rc::new(|v: &mut NetViewer| v.request_mode(MODE_AGENT)) as NetAct),
                },
                MenuItem {
                    label: MITM_MODE_TITLE.to_string(),
                    act: Some(Rc::new(|v: &mut NetViewer| v.request_mode(MODE_MITM)) as NetAct),
                },
            ],
            ..Default::default()
        };
        if self.mode == MODE_MITM {
            menu.selected = 1;
        }
        (self.menu, self.focus) = (Some(menu), NetFocus::NetMenu);
    }

    /// request_mode asks jacad to switch the mode. The switch stops the captures the new mode
    /// doesn't offer, this one too, and jacad publishes the new mode and capture state when it is
    /// done.
    pub fn request_mode(&mut self, mode: &str) {
        if mode == self.mode {
            return;
        }
        self.err.clear();
        let c = self.p.client();
        let me = self.me.clone();
        let mode = mode.to_string();
        self.p.go(
            {
                let mode = mode.clone();
                move || {
                    c.call_timeout::<Ignore>(
                        "network.setMode",
                        serde_json::json!({ "mode": mode }),
                        SET_MODE_TIMEOUT,
                    )
                    .err()
                    .map(|e| e.to_string())
                }
            },
            move |err| {
                with_mut(&me, |v| {
                    if let Some(err) = err {
                        v.err = err;
                        return;
                    }
                    v.set_mode(&NetModeState { mode, ..Default::default() });
                });
            },
        );
    }

    /// chooser_rows draws the capture chooser into out, a column w cells wide that may grow to n
    /// rows: the device, then one row for each source the mode offers, the selected one reversed.
    /// It records each row's screen rows for the mouse.
    pub fn chooser_rows(&mut self, out: Vec<String>, w: i64, n: i64) -> Vec<String> {
        let mut out = out;
        let add = |out: &mut Vec<String>, s: String| {
            if (out.len() as i64) < n {
                out.push(pad_styled(&s, w));
            }
        };
        add(&mut out, String::new());
        add(
            &mut out,
            format!("  {SGR_BOLD}{}{SGR_RESET}", clip(&sanitize(&self.device.display_model()), w - 2)),
        );
        let sources = self.chooser_sources();
        if sources.is_empty() {
            return out; // nothing this device can capture with in the current mode
        }
        add(&mut out, format!("  {SGR_DIM}{}{SGR_RESET}", clip("Choose how to capture traffic", w - 2)));
        self.chooser_row = clamp_index(self.chooser_row, sources.len() as i64);
        for (i, id) in sources.iter().enumerate() {
            let (mut title, mut detail) = (
                " Inspect app ".to_string(),
                "Inspect one debuggable app in-process — call stacks behind each request, no CA.".to_string(),
            );
            if id == SOURCE_MITM {
                (title, detail) = (" Device proxy ".to_string(), TRANSPORT_MITM_PROXY.capture_detail());
            }
            let mut style = SGR_BOLD;
            if i as i64 == self.chooser_row {
                style = SGR_REV;
            }
            add(&mut out, String::new());
            let first = self.list_top - 1 + out.len() as i64;
            add(&mut out, format!("  {style}{title}{SGR_RESET}"));
            add(&mut out, String::new());
            add(&mut out, format!("  {SGR_DIM}{}{SGR_RESET}", clip(&detail, w - 2)));
            if id == SOURCE_MITM && self.device.platform == "iosSimulator" {
                add(&mut out, format!("  {SGR_DIM}{}{SGR_RESET}", clip(SIMULATOR_SYSTEM_PROXY_NOTE, w - 2)));
            }
            self.chooser_hits.push(Hit { x0: first, x1: self.list_top - 1 + out.len() as i64 - 1, act: () });
        }
        out
    }

    /// shows_setup_banner is the certificate banner: the device proxy needs Jaca's certificate on
    /// the device and it isn't there yet, or an install or reboot is running or has a result to
    /// show.
    pub fn shows_setup_banner(&self) -> bool {
        if !self.opened || self.device.is_mac() {
            return false;
        }
        (self.state.proxy_needs_setup && !self.state.ca_ready)
            || !self.setup.busy.is_empty()
            || !self.setup.outcome.is_empty()
    }

    /// can_install_ca is whether I installs the certificate: on an Android device or an iOS
    /// Simulator, with the banner shown or the device proxy chosen, and no install or reboot
    /// running.
    pub fn can_install_ca(&self) -> bool {
        if self.device.platform != "android" && self.device.platform != "iosSimulator" {
            return false;
        }
        self.setup.busy.is_empty() && (self.shows_setup_banner() || self.source_id() == SOURCE_MITM)
    }

    /// install_ca is the I key: jacad installs Jaca's certificate on the capture's device, into the
    /// system store where it can, else into Download for the user to install.
    pub fn install_ca(&mut self) {
        if !self.can_install_ca() {
            return;
        }
        self.err.clear();
        self.setup =
            SetupBanner { busy: "Installing Jaca's certificate…".to_string(), ..Default::default() }; // COPY-PENDING
        let c = self.p.client();
        let id = self.id.clone();
        let me = self.me.clone();
        self.p.go(
            move || {
                c.call_timeout::<InstallCaResult>(
                    "network.installCA",
                    serde_json::json!({ "id": id }),
                    DEVICE_TIMEOUT,
                )
            },
            move |r| {
                with_mut(&me, |v| v.setup = install_outcome(r));
            },
        );
    }

    /// reboot_simulator is the B key after a simulator install: jacad reboots the simulator, so
    /// its apps trust the new certificate.
    pub fn reboot_simulator(&mut self) {
        if self.device.platform != "iosSimulator" || !self.setup.busy.is_empty() {
            return;
        }
        self.err.clear();
        self.setup = SetupBanner { busy: "Rebooting the simulator…".to_string(), ..Default::default() }; // COPY-PENDING
        let c = self.p.client();
        let id = self.id.clone();
        let me = self.me.clone();
        self.p.go(
            move || {
                c.call_timeout::<Ignore>(
                    "network.rebootSimulator",
                    serde_json::json!({ "id": id }),
                    DEVICE_TIMEOUT,
                )
                .err()
                .map(|e| e.to_string())
            },
            move |err| {
                with_mut(&me, |v| {
                    if let Some(err) = err {
                        v.setup = SetupBanner {
                            outcome: err,
                            failed: true,
                            offer_reboot: true,
                            ..Default::default()
                        };
                        return;
                    }
                    v.setup = SetupBanner {
                        outcome: "The simulator restarted. Its apps now trust Jaca's certificate."
                            .to_string(),
                        ..Default::default()
                    }; // COPY-PENDING
                });
            },
        );
    }

    /// dismiss_setup is the x key: it hides the banner, and tells jacad that the setup prompt was
    /// dismissed.
    pub fn dismiss_setup(&mut self) {
        if !self.setup.busy.is_empty() {
            return; // the result is still to come
        }
        self.setup = SetupBanner::default();
        if self.state.proxy_needs_setup {
            self.state.proxy_needs_setup = false; // jacad publishes the same once it has cleared it
            self.call("network.clearProxyNeedsSetup", serde_json::json!({ "id": self.id }));
        }
    }

    /// setup_banner draws the certificate banner, cols cells wide on every row: the prompt, a call
    /// in flight, or what the last call did, wrapped onto up to three rows.
    pub fn setup_banner(&self, cols: i64) -> Vec<String> {
        if cols < 4 {
            return vec![" ".repeat(cols.max(0) as usize)];
        }
        let (mut text, mut style) = (
            "Install Jaca's certificate on the device: I install · x dismiss".to_string(),
            SGR_YELLOW.to_string(),
        );
        if !self.setup.busy.is_empty() {
            text = self.setup.busy.clone();
        } else if !self.setup.outcome.is_empty() {
            text = self.setup.outcome.clone();
            if self.setup.failed {
                style = SGR_RED.to_string();
            }
        }
        let mut lines = wrap_cells(&text, cols - 2);
        lines.truncate(SETUP_BANNER_MAX_ROWS as usize);
        lines.iter().map(|l| pad_styled(&format!("{style}▌{SGR_RESET} {l}"), cols)).collect()
    }
}

/// SetupBanner is what the certificate banner shows besides its prompt: a call in flight, or
/// what the last one did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetupBanner {
    /// the call in flight, "" for none
    pub busy: String,
    /// what the last install or reboot did, "" for nothing yet
    pub outcome: String,
    /// the outcome is an error
    pub failed: bool,
    /// a simulator install is done, and a reboot makes its apps trust the certificate
    pub offer_reboot: bool,
}

/// install_outcome is what the banner shows after network.installCA. Go's (result, err) pair is
/// the call's Res: an Err is Go's non-nil err.
pub fn install_outcome(r: Res<InstallCaResult>) -> SetupBanner {
    let result = match r {
        Err(err) => return SetupBanner { outcome: err.to_string(), failed: true, ..Default::default() },
        Ok(result) => result,
    };
    if result.outcome == "installed" && result.reboot_advised {
        return SetupBanner {
            outcome: "Jaca's certificate is installed in the simulator. Reboot it so its apps trust the certificate: B reboot · x dismiss".to_string(),
            offer_reboot: true,
            ..Default::default()
        }; // COPY-PENDING
    } else if result.outcome == "installed" {
        return SetupBanner {
            outcome: "Jaca's certificate is installed in the device's system store.".to_string(),
            ..Default::default()
        };
    } else if result.outcome == "needsUser" {
        return SetupBanner {
            outcome: "Jaca copied its certificate to Download/JacaProxyCA.pem. Install it in Settings > Security > Encryption & credentials > Install a certificate > CA certificate.".to_string(),
            ..Default::default()
        };
    } else if !result.message.is_empty() {
        return SetupBanner { outcome: result.message, failed: true, ..Default::default() };
    }
    // An outcome this client doesn't know: show the prompt again rather than invent a result.
    SetupBanner::default()
}

/// SETUP_BANNER_MAX_ROWS is the most rows the certificate banner takes; longer text is cut.
pub const SETUP_BANNER_MAX_ROWS: i64 = 3;

/// SIMULATOR_SYSTEM_PROXY_NOTE is CaptureSourceRegistry.simulatorSystemProxyNote: the simulator's
/// device proxy changes the whole Mac, so its chooser row says so before the start.
pub const SIMULATOR_SYSTEM_PROXY_NOTE: &str = "On the iOS Simulator this sets the Mac's system proxy while the capture runs. Other Mac apps pass through and are not recorded."; // COPY-PENDING
