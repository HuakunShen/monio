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
        /// Server vendor string, for example "The X.Org Foundation" or "XWayland".
        vendor: String,
        extensions: Vec<String>,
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
    /// Only read when `owner` is `Owned`; otherwise `NotTested`.
    pub source_types: Fact<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionFacts {
    pub env: EnvFacts,
    pub x: Fact<XOutcome>,
    pub portal: Fact<PortalFacts>,
}
