//! G12: the headless "permissions check and first-run guide" for any embedder (design: native/G12-DESIGN.md).
//!
//! Pure data and logic, no OS calls: which OS permission each capability group needs, which process must hold it,
//! how a human grants it, and the System Settings deep link (a string; opening it is the CLI's job, only when a human
//! runs `monio permissions open` in a terminal). OS states come from an [`OsPermissionReader`]; readers must be
//! read-only (preflight/status APIs). There is deliberately no request function anywhere in this module.

use crate::permissions::Evidence;
use crate::registry::GROUPS;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const REPORT_SCHEMA: &str = "monio.permissions.v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OsPermission {
    ScreenRecording,
    Accessibility,
    InputMonitoring,
    Microphone,
    Camera,
}

impl OsPermission {
    pub const ALL: [OsPermission; 5] = [
        OsPermission::ScreenRecording,
        OsPermission::Accessibility,
        OsPermission::InputMonitoring,
        OsPermission::Microphone,
        OsPermission::Camera,
    ];
    pub fn name(self) -> &'static str {
        match self {
            OsPermission::ScreenRecording => "screenRecording",
            OsPermission::Accessibility => "accessibility",
            OsPermission::InputMonitoring => "inputMonitoring",
            OsPermission::Microphone => "microphone",
            OsPermission::Camera => "camera",
        }
    }
    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.name() == s)
    }
    /// The System Settings pane anchor (macOS). Data only.
    pub fn mac_pane(self) -> &'static str {
        match self {
            OsPermission::ScreenRecording => "Privacy_ScreenCapture",
            OsPermission::Accessibility => "Privacy_Accessibility",
            OsPermission::InputMonitoring => "Privacy_ListenEvent",
            OsPermission::Microphone => "Privacy_Microphone",
            OsPermission::Camera => "Privacy_Camera",
        }
    }
    /// `x-apple.systempreferences:` deep link. A fixed string per permission: never built from caller input.
    pub fn mac_settings_url(self) -> String {
        format!(
            "x-apple.systempreferences:com.apple.preference.security?{}",
            self.mac_pane()
        )
    }
    fn mac_label(self) -> &'static str {
        match self {
            OsPermission::ScreenRecording => "Screen & System Audio Recording",
            OsPermission::Accessibility => "Accessibility",
            OsPermission::InputMonitoring => "Input Monitoring",
            OsPermission::Microphone => "Microphone",
            OsPermission::Camera => "Camera",
        }
    }
}

/// Status of one OS permission or one group. `notGranted`: a boolean preflight said no, which cannot tell
/// "denied" from "never asked" (CGPreflightScreenCaptureAccess, AXIsProcessTrusted). `notRequired`: the group needs
/// no OS permission. `notApplicable`: the OS has no such grant for this API. `unsupported`: monio cannot read it here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GrantState {
    Granted,
    Denied,
    NotDetermined,
    NotGranted,
    Unknown,
    Unsupported,
    NotApplicable,
    NotRequired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Platform {
    Macos,
    Windows,
    Linux,
    Other,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Platform::Macos
        } else if cfg!(windows) {
            Platform::Windows
        } else if cfg!(target_os = "linux") {
            Platform::Linux
        } else {
            Platform::Other
        }
    }
}

/// One read of one OS permission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reading {
    pub state: GrantState,
    pub evidence: Evidence,
    /// Which API produced the state (e.g. "CGPreflightScreenCaptureAccess"), or why there is none.
    pub source: String,
}

/// Read-only source of OS permission states. Implementations MUST NOT prompt, request, or open anything.
pub trait OsPermissionReader {
    fn read(&self, group: &str, permission: OsPermission) -> Reading;
}

/// SIMULATED reader for tests and the guide example: fixed states, evidence `simulated`, unlisted = notDetermined.
#[derive(Debug, Clone, Default)]
pub struct SimulatedReader {
    pub states: BTreeMap<OsPermission, GrantState>,
}

impl SimulatedReader {
    /// Parse `screenRecording=granted,accessibility=denied,...`. Unknown names or states are an error.
    pub fn parse(spec: &str) -> Result<Self, String> {
        let mut states = BTreeMap::new();
        for part in spec.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let (k, v) = part
                .split_once('=')
                .ok_or_else(|| format!("expected permission=state, got `{part}`"))?;
            let p = OsPermission::from_name(k.trim())
                .ok_or_else(|| format!("unknown permission `{k}`"))?;
            let s: GrantState = serde_json::from_value(serde_json::Value::String(v.trim().into()))
                .map_err(|_| format!("unknown state `{v}`"))?;
            states.insert(p, s);
        }
        Ok(Self { states })
    }
}

impl OsPermissionReader for SimulatedReader {
    fn read(&self, _group: &str, p: OsPermission) -> Reading {
        Reading {
            state: *self.states.get(&p).unwrap_or(&GrantState::NotDetermined),
            evidence: Evidence::Simulated,
            source: "simulated".into(),
        }
    }
}

/// The process that calls the OS API for a group. macOS attributes the grant to the RESPONSIBLE process (the app that
/// launched the chain: the embedding app bundle, or the terminal for a shell launch), not necessarily this binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProcessRole {
    Host,
    CaptureHelper,
    DisplayHelper,
    RecordHelper,
    WindowHelper,
    WindowManageHelper,
    UiTreeHelper,
    InputHelper,
    MenuHelper,
    /// No monio provider calls the API yet (camera): the embedding app itself would.
    Embedder,
}

impl ProcessRole {
    pub fn binary(self) -> &'static str {
        match self {
            ProcessRole::Host => "monio-host",
            ProcessRole::CaptureHelper => "monio-capture-helper",
            ProcessRole::DisplayHelper => "monio-display-helper",
            ProcessRole::RecordHelper => "monio-record-helper",
            ProcessRole::WindowHelper => "monio-window-helper",
            ProcessRole::WindowManageHelper => "monio-window-manage-helper",
            ProcessRole::UiTreeHelper => "monio-ui-tree-helper",
            ProcessRole::InputHelper => "monio-input-helper",
            ProcessRole::MenuHelper => "monio-menu-helper",
            ProcessRole::Embedder => "embedding-app",
        }
    }
}

/// What the caller knows about the process chain. Everything optional: unknown stays unknown.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttributionContext {
    /// Who produced the readings (e.g. "monio-host /path" or "monio CLI (this terminal)").
    pub measured_by: String,
    /// Known paths per role binary name (e.g. "monio-capture-helper" -> "/App.app/Contents/Helpers/...").
    pub paths: BTreeMap<String, String>,
    /// Bundle id of the likely responsible app (macOS: `__CFBundleIdentifier` of the launching app). Inferred.
    pub responsible_bundle_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeldBy {
    pub role: ProcessRole,
    pub binary: String,
    pub path: Option<String>,
    /// Inferred, not proven: the app macOS will most likely list in System Settings.
    pub responsible_bundle_id: Option<String>,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Need {
    pub permission: OsPermission,
    pub state: GrantState,
    pub evidence: Evidence,
    pub source: String,
    pub held_by: HeldBy,
    pub how_to_grant: String,
    /// Deep link string (data only); None off macOS.
    pub settings_url: Option<String>,
    /// Name accepted by `monio permissions open <pane>`.
    pub pane: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupReport {
    pub group: String,
    pub capabilities: Vec<String>,
    pub status: GrantState,
    pub needs: Vec<Need>,
    /// Why the status is what it is when there is nothing to grant (notRequired/notApplicable/unsupported).
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionsReport {
    pub schema: String,
    pub platform: Platform,
    pub measured_by: String,
    /// True when any reading is simulated: never present such a report as the real OS state.
    pub simulated: bool,
    pub groups: Vec<GroupReport>,
    /// Ordered human steps for whatever is not granted (empty when nothing is owed).
    pub steps: Vec<String>,
}

/// macOS: which OS permissions a group needs and which process calls the API. Source: the helpers' own preflight
/// calls (swift/Sources/Monio*Helper) and the host's G14 providers (host/src/input_hook.rs).
pub fn mac_needs(group: &str) -> &'static [(OsPermission, ProcessRole)] {
    use OsPermission::*;
    use ProcessRole::*;
    match group {
        "screen" => &[(ScreenRecording, CaptureHelper)],
        "audio-system" => &[(ScreenRecording, CaptureHelper)],
        "audio-mic" => &[(Microphone, RecordHelper)],
        "camera" => &[(Camera, Embedder)],
        "input-observe" => &[(Accessibility, Host)],
        "input-control" => &[(Accessibility, InputHelper)],
        "ui-tree" => &[(Accessibility, UiTreeHelper)],
        "ui-act" => &[(Accessibility, InputHelper)],
        "window" => &[(Accessibility, WindowManageHelper)],
        "record" => &[(ScreenRecording, RecordHelper)],
        "display" => &[(ScreenRecording, DisplayHelper)],
        "input-hook" => &[(InputMonitoring, Host), (Accessibility, Host)],
        "input-inject" => &[(Accessibility, Host)],
        "menu" => &[(Accessibility, MenuHelper)],
        "scroll-capture" => &[
            (ScreenRecording, CaptureHelper),
            (Accessibility, InputHelper),
        ],
        // core, audio-playback, trajectory, obs, cursor, annotation, encode, mcp: no OS permission.
        _ => &[],
    }
}

/// Windows/Linux answer per group: (state, reason). Never a fake grant.
fn other_os(platform: Platform, group: &str) -> (GrantState, &'static str) {
    if mac_needs(group).is_empty() {
        return (GrantState::NotRequired, "this group needs no OS permission");
    }
    match (platform, group) {
        (Platform::Windows, "audio-mic" | "camera") => (
            GrantState::Unsupported,
            "Windows has a per-app privacy switch for this device; monio does not read it yet (Settings > Privacy & security)",
        ),
        (Platform::Windows, _) => (
            GrantState::NotApplicable,
            "Windows has no per-app grant for this API; UIPI still blocks input into higher-integrity windows",
        ),
        (Platform::Linux, "input-hook" | "input-inject") => (
            GrantState::Unsupported,
            "X11 needs no grant; the evdev backend needs membership of the `input` group, which monio does not check",
        ),
        (Platform::Linux, _) => (
            GrantState::Unsupported,
            "Linux has no TCC equivalent; on Wayland access goes through portals, which monio does not read",
        ),
        _ => (GrantState::Unsupported, "no permission model for this OS"),
    }
}

fn responsible_text(bundle: Option<&str>, binaries: &str) -> String {
    if binaries == "your embedding app" {
        return binaries.into();
    }
    match bundle {
        Some(b) => format!("the app that launches {binaries} (likely `{b}`)"),
        None => format!(
            "the app that launches {binaries} (your embedding app, or the terminal when started from a shell)"
        ),
    }
}

fn how_to_grant(p: OsPermission, who: &str) -> String {
    format!(
        "Open System Settings > Privacy & Security > {}, turn it on for {who}, then quit and reopen that app. A person must do this; monio never asks the OS for it.",
        p.mac_label()
    )
}

fn aggregate(states: &[GrantState]) -> GrantState {
    use GrantState::*;
    if states.is_empty() {
        return NotRequired;
    }
    for s in [Denied, NotGranted, NotDetermined, Unknown, Unsupported] {
        if states.contains(&s) {
            return s;
        }
    }
    if states.iter().all(|s| *s == Granted) {
        Granted
    } else {
        NotApplicable
    }
}

/// Build the full report for every registry group. Only `reader` touches the OS (read-only).
pub fn build_report(
    platform: Platform,
    reader: &dyn OsPermissionReader,
    ctx: &AttributionContext,
) -> PermissionsReport {
    let mut simulated = false;
    let mut owed: BTreeMap<OsPermission, Vec<String>> = BTreeMap::new();
    let groups = GROUPS
        .iter()
        .map(|g| {
            let caps = g.capabilities.iter().map(|c| c.to_string()).collect();
            if platform != Platform::Macos {
                let (status, reason) = other_os(platform, g.id);
                return GroupReport {
                    group: g.id.into(),
                    capabilities: caps,
                    status,
                    needs: vec![],
                    reason: Some(reason.into()),
                };
            }
            let needs: Vec<Need> = mac_needs(g.id)
                .iter()
                .map(|&(p, role)| {
                    let r = reader.read(g.id, p);
                    simulated |= r.evidence == Evidence::Simulated;
                    let held = HeldBy {
                        role,
                        binary: role.binary().into(),
                        path: ctx.paths.get(role.binary()).cloned(),
                        responsible_bundle_id: ctx.responsible_bundle_id.clone(),
                        note: "macOS attributes the grant to the responsible app of the process chain; unproven per machine (M02)".into(),
                    };
                    let binary = match role {
                        ProcessRole::Embedder => "your embedding app".to_string(),
                        _ => held.binary.clone(),
                    };
                    let how = how_to_grant(
                        p,
                        &responsible_text(held.responsible_bundle_id.as_deref(), &binary),
                    );
                    if r.state != GrantState::Granted {
                        let v = owed.entry(p).or_default();
                        if !v.contains(&binary) {
                            v.push(binary);
                        }
                    }
                    Need {
                        permission: p,
                        state: r.state,
                        evidence: r.evidence,
                        source: r.source,
                        held_by: held,
                        how_to_grant: how,
                        settings_url: Some(p.mac_settings_url()),
                        pane: Some(p.name().into()),
                    }
                })
                .collect();
            let status = aggregate(&needs.iter().map(|n| n.state).collect::<Vec<_>>());
            GroupReport {
                group: g.id.into(),
                capabilities: caps,
                status,
                reason: needs
                    .is_empty()
                    .then(|| "this group needs no OS permission".into()),
                needs,
            }
        })
        .collect();
    let steps = owed
        .into_iter()
        .map(|(p, bins)| {
            let who = responsible_text(ctx.responsible_bundle_id.as_deref(), &bins.join(", "));
            format!(
                "{} ({}): {}",
                p.mac_label(),
                p.name(),
                how_to_grant(p, &who)
            )
        })
        .collect();
    PermissionsReport {
        schema: REPORT_SCHEMA.into(),
        platform,
        measured_by: ctx.measured_by.clone(),
        simulated,
        groups,
        steps,
    }
}

/// Plain-text guide for a terminal.
pub fn render_guide(r: &PermissionsReport) -> String {
    let mut s = String::new();
    s.push_str(&format!(
        "monio permissions guide ({}; platform {:?}; measured by {})\n",
        r.schema, r.platform, r.measured_by
    ));
    if r.simulated {
        s.push_str("SIMULATED: these states come from a test provider, not from the OS.\n");
    }
    s.push('\n');
    for g in &r.groups {
        let st = serde_json::to_value(g.status).unwrap();
        s.push_str(&format!(
            "{:<15} {:<14} {}\n",
            g.group,
            st.as_str().unwrap_or("?"),
            g.capabilities.join(",")
        ));
        for n in &g.needs {
            let ns = serde_json::to_value(n.state).unwrap();
            s.push_str(&format!(
                "    needs {:<16} {:<13} held by {}{}\n",
                n.permission.name(),
                ns.as_str().unwrap_or("?"),
                n.held_by.binary,
                n.held_by
                    .path
                    .as_deref()
                    .map(|p| format!(" ({p})"))
                    .unwrap_or_default()
            ));
        }
        if let Some(reason) = &g.reason
            && g.status != GrantState::NotRequired
        {
            s.push_str(&format!("    {reason}\n"));
        }
    }
    s.push('\n');
    if r.steps.is_empty() {
        s.push_str("Nothing to grant.\n");
    } else {
        s.push_str("Steps (a person does these; monio never asks the OS):\n");
        for (i, st) in r.steps.iter().enumerate() {
            s.push_str(&format!("  {}. {st}\n", i + 1));
        }
        if r.platform == Platform::Macos {
            s.push_str("To open a pane from YOUR terminal: monio permissions open <screenRecording|accessibility|inputMonitoring|microphone|camera>\n");
        }
    }
    s
}

/// Why `monio permissions open` refuses, or Ok when a human runs it in a terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenRefusal {
    NotATerminal,
    ViaMcpOrHost,
    UnknownPane,
    NotMacos,
}

/// Gate for `monio permissions open <pane>`: only an interactive terminal, never under MCP or the host.
/// `via_marker` is true when `MONIO_VIA_MCP` or `MONIO_VIA_HOST` is set in the environment.
pub fn open_target(
    pane: &str,
    platform: Platform,
    stdin_is_tty: bool,
    via_marker: bool,
) -> Result<String, OpenRefusal> {
    if via_marker {
        return Err(OpenRefusal::ViaMcpOrHost);
    }
    if !stdin_is_tty {
        return Err(OpenRefusal::NotATerminal);
    }
    let p = OsPermission::from_name(pane).ok_or(OpenRefusal::UnknownPane)?;
    if platform != Platform::Macos {
        return Err(OpenRefusal::NotMacos);
    }
    Ok(p.mac_settings_url())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> AttributionContext {
        AttributionContext {
            measured_by: "test".into(),
            paths: BTreeMap::from([(
                "monio-capture-helper".into(),
                "/A.app/Contents/Helpers/monio-capture-helper".into(),
            )]),
            responsible_bundle_id: Some("com.example.embedder".into()),
        }
    }
    fn sim(spec: &str) -> SimulatedReader {
        SimulatedReader::parse(spec).unwrap()
    }
    fn group<'a>(r: &'a PermissionsReport, id: &str) -> &'a GroupReport {
        r.groups.iter().find(|g| g.group == id).unwrap()
    }

    #[test]
    fn every_registry_group_is_reported_once() {
        let r = build_report(Platform::Macos, &sim(""), &ctx());
        assert_eq!(r.groups.len(), GROUPS.len());
        for g in GROUPS {
            assert_eq!(r.groups.iter().filter(|x| x.group == g.id).count(), 1);
        }
    }

    #[test]
    fn each_permission_each_state_simulated() {
        for p in OsPermission::ALL {
            for st in [
                GrantState::Granted,
                GrantState::Denied,
                GrantState::NotDetermined,
            ] {
                let mut reader = SimulatedReader::default();
                for q in OsPermission::ALL {
                    reader.states.insert(q, GrantState::Granted);
                }
                reader.states.insert(p, st);
                let r = build_report(Platform::Macos, &reader, &ctx());
                assert!(r.simulated);
                for g in &r.groups {
                    let uses = g.needs.iter().any(|n| n.permission == p);
                    let want = if g.needs.is_empty() {
                        GrantState::NotRequired
                    } else if uses {
                        st
                    } else {
                        GrantState::Granted
                    };
                    assert_eq!(g.status, want, "{p:?}={st:?} group {}", g.group);
                }
                assert_eq!(
                    r.steps.is_empty(),
                    st == GrantState::Granted,
                    "{p:?} {st:?}"
                );
            }
        }
    }

    #[test]
    fn attribution_and_links() {
        let r = build_report(Platform::Macos, &sim("screenRecording=denied"), &ctx());
        let n = &group(&r, "screen").needs[0];
        assert_eq!(n.permission, OsPermission::ScreenRecording);
        assert_eq!(n.held_by.role, ProcessRole::CaptureHelper);
        assert_eq!(
            n.held_by.path.as_deref(),
            Some("/A.app/Contents/Helpers/monio-capture-helper")
        );
        assert_eq!(
            n.settings_url.as_deref(),
            Some("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
        );
        assert!(n.how_to_grant.contains("com.example.embedder"));
        assert!(n.how_to_grant.contains("never asks the OS"));
        let hook = group(&r, "input-hook");
        assert_eq!(hook.needs.len(), 2);
        assert!(
            hook.needs
                .iter()
                .all(|n| n.held_by.role == ProcessRole::Host)
        );
    }

    #[test]
    fn denied_beats_not_determined() {
        assert_eq!(
            aggregate(&[GrantState::NotDetermined, GrantState::Denied]),
            GrantState::Denied
        );
        assert_eq!(aggregate(&[]), GrantState::NotRequired);
    }

    #[test]
    fn windows_and_linux_never_fake_a_grant() {
        for plat in [Platform::Windows, Platform::Linux, Platform::Other] {
            let r = build_report(plat, &sim("screenRecording=granted"), &ctx());
            assert!(r.steps.is_empty());
            for g in &r.groups {
                assert_ne!(g.status, GrantState::Granted, "{plat:?} {}", g.group);
                assert!(g.needs.is_empty());
                assert!(g.reason.is_some());
            }
            assert_eq!(group(&r, "core").status, GrantState::NotRequired);
        }
        let w = build_report(Platform::Windows, &sim(""), &ctx());
        assert_eq!(group(&w, "screen").status, GrantState::NotApplicable);
        assert_eq!(group(&w, "camera").status, GrantState::Unsupported);
        let l = build_report(Platform::Linux, &sim(""), &ctx());
        assert_eq!(group(&l, "screen").status, GrantState::Unsupported);
    }

    #[test]
    fn open_refuses_unless_human_terminal() {
        let m = Platform::Macos;
        assert_eq!(
            open_target("screenRecording", m, false, false),
            Err(OpenRefusal::NotATerminal)
        );
        assert_eq!(
            open_target("screenRecording", m, true, true),
            Err(OpenRefusal::ViaMcpOrHost)
        );
        assert_eq!(
            open_target("screenRecording", m, false, true),
            Err(OpenRefusal::ViaMcpOrHost)
        );
        assert_eq!(
            open_target("https://evil.example", m, true, false),
            Err(OpenRefusal::UnknownPane)
        );
        assert_eq!(
            open_target("camera", Platform::Linux, true, false),
            Err(OpenRefusal::NotMacos)
        );
        assert_eq!(
            open_target("accessibility", m, true, false).unwrap(),
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
        );
    }

    #[test]
    fn simulated_spec_rejects_garbage() {
        assert!(SimulatedReader::parse("screenRecording=granted,camera=denied").is_ok());
        assert!(SimulatedReader::parse("foo=granted").is_err());
        assert!(SimulatedReader::parse("camera=yes").is_err());
        assert!(SimulatedReader::parse("camera").is_err());
    }

    /// Stable shape: the key set of every level is pinned. Changing it is a schema change (bump REPORT_SCHEMA).
    #[test]
    fn report_shape_snapshot() {
        let r = build_report(
            Platform::Macos,
            &sim("screenRecording=granted,accessibility=denied"),
            &ctx(),
        );
        let v = serde_json::to_value(&r).unwrap();
        let keys = |v: &serde_json::Value| {
            let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
            k.sort();
            k.join(",")
        };
        assert_eq!(
            keys(&v),
            "groups,measuredBy,platform,schema,simulated,steps"
        );
        assert_eq!(v["schema"], "monio.permissions.v1");
        let screen = v["groups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["group"] == "screen")
            .unwrap();
        assert_eq!(keys(screen), "capabilities,group,needs,reason,status");
        assert_eq!(
            keys(&screen["needs"][0]),
            "evidence,heldBy,howToGrant,pane,permission,settingsUrl,source,state"
        );
        assert_eq!(
            keys(&screen["needs"][0]["heldBy"]),
            "binary,note,path,responsibleBundleId,role"
        );
        assert_eq!(screen["status"], "granted");
        assert_eq!(screen["needs"][0]["heldBy"]["role"], "captureHelper");
        let ui = v["groups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["group"] == "ui-tree")
            .unwrap();
        assert_eq!(ui["status"], "denied");
        // Round trip.
        let back: PermissionsReport = serde_json::from_value(v).unwrap();
        assert_eq!(back, r);
    }
}
