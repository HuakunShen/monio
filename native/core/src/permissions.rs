use serde::{Deserialize, Serialize};

/// Capabilities are split; a grant of one never implies another.
pub const CAPABILITIES: &[&str] = &[
    "target.select",
    "metadata.list",
    "screen.read",
    "screen.record",
    "audio.mic",
    "audio.playback",
    "audio.system",
    "camera.read",
    "input.observe",
    "input.grab",
    "input.control",
    "input.control.foreground",
    "ui.read",
    "ui.act",
    "window.list",
    "window.manage",
    "trajectory.record",
    "artifact.export",
    // Groups input-hook / input-inject (G14): global hook and injection. Never implied by input.control or screen.*.
    "input.hook.listen",
    "input.hook.listen.keys",
    "input.hook.grab",
    "input.inject",
    "input.inject.keys",
    "screen.display.read",
    "menu.read",
    "menu.invoke",
    "stream.encode",
    "screen.scroll",
    "obs.publish",
    "cursor.control",
    "screen.annotate",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Granted,
    Denied,
    NotDetermined,
    Unknown,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Evidence {
    OsQuery,
    Exercised,
    Inferred,
    Unknown,
    Simulated,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub capability: String,
    pub supported: bool,
    pub state: State,
    pub evidence: Evidence,
    /// Which app/process the OS attributes the permission to (unknown until measured).
    pub owner: Option<String>,
    pub can_request: bool,
    pub next_actions: Vec<String>,
}

/// Read-only probe interface. Implementations must never prompt or have side effects.
pub trait PermissionProbe: Send + Sync {
    fn check(&self, capability: &str) -> Status;
}

/// Synthetic probe for tests and the fake lab: fixed answers, evidence = Simulated.
pub struct SyntheticProbe {
    pub granted: Vec<String>,
}
impl PermissionProbe for SyntheticProbe {
    fn check(&self, c: &str) -> Status {
        let known = CAPABILITIES.contains(&c);
        let granted = self.granted.iter().any(|g| g == c);
        Status {
            capability: c.into(),
            supported: known,
            state: if !known {
                State::Unsupported
            } else if granted {
                State::Granted
            } else {
                State::Unknown
            },
            evidence: Evidence::Simulated,
            owner: None,
            can_request: known && !granted,
            next_actions: if known && !granted {
                vec!["openSettings".into()]
            } else {
                vec![]
            },
        }
    }
}
