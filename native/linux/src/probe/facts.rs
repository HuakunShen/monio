//! The fact types. `Fact::NotTested` means the probe did not ask; `Fact::Unknown` means it asked
//! and got no usable answer. Neither one is a claim that a feature is missing.

/// A value that was measured, not tested, or unknown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fact<T> {
    Measured(T),
    /// The probe did not ask (no source, or a precondition was false).
    NotTested,
    /// Asked, but the answer was unusable. The string is the reason.
    Unknown(&'static str),
}

/// Environment clues. These are measured (we read them), but they are only clues: they never
/// decide the provider on their own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvFacts {
    pub xdg_session_type: Option<String>,
    pub wayland_display_set: bool,
    pub display_set: bool,
}

/// Result of an X connection attempt made by the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XOutcome {
    Opened {
        /// Server vendor string. Informational only: the decision never reads it, because the
        /// vendor text of a real XWayland server is "The X.Org Foundation" (review 28, MF-1).
        vendor: String,
        /// Extension names as the server reports them, for example "XWAYLAND" on XWayland.
        extensions: Vec<String>,
        /// RandR output names, for example "HDMI-1" or "XWAYLAND0". `NotTested` when the source
        /// did not list them; without them XWayland cannot be ruled out.
        outputs: Fact<Vec<String>>,
        /// The SECURITY extension reports the connection as untrusted.
        untrusted: bool,
    },
    Failed(String),
}

/// Whether `org.freedesktop.portal.Desktop` has an owner on the bus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameOwner {
    Owned,
    NotOwned,
    Unknown(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalFacts {
    pub owner: NameOwner,
    /// Only read when `owner` is `Owned`; otherwise `NotTested`.
    pub screencast_version: Fact<u32>,
    /// ScreenCast `AvailableSourceTypes` bit set. Only read when `owner` is `Owned`; otherwise
    /// `NotTested`. Window capture needs bit 2 (review 28, MF-2).
    pub source_types: Fact<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionFacts {
    pub env: EnvFacts,
    pub x: Fact<XOutcome>,
    pub portal: Fact<PortalFacts>,
}
