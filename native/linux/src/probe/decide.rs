//! Turns facts into a decision (design `01` 5.1 table). Measured facts decide. Environment clues
//! only ever block an X11 claim; they never grant one. An unmeasured or unknown fact gives
//! `NotDetermined`, never `None` and never a provider.
//!
//! Review 28 rules:
//! - XWayland is recognized only by its markers: the extension `XWAYLAND` or a RandR output name
//!   starting with `XWAYLAND`. The vendor string is never used.
//! - Plain X11 needs measured output names and no Wayland hint. Without them XWayland cannot be
//!   ruled out, so the answer is `NotDetermined`.
//! - The portal provides window capture only when its source types were measured and include the
//!   window bit. Measured without that bit gives `PortalWithoutWindows`.

use super::facts::{Fact, NameOwner, PortalFacts, SessionFacts, XOutcome};

/// ScreenCast `AvailableSourceTypes` bit for windows (xdg-desktop-portal: 1 monitor, 2 window, 4 virtual).
pub const SOURCE_TYPE_WINDOW: u32 = 2;

/// The X extension name that XWayland advertises.
pub const XWAYLAND_EXTENSION: &str = "XWAYLAND";
/// Prefix of the RandR output names that XWayland creates.
pub const XWAYLAND_OUTPUT_PREFIX: &str = "XWAYLAND";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Plain X server, outputs measured, Composite present, trusted connection. `screen.read` can be
    /// offered; the X server has no system permission (Monio's own approval is the only gate).
    X11,
    /// As `X11`, but the connection is untrusted: offer only with a visible warning.
    X11Untrusted,
    /// Plain X server without Composite: no window capture is claimed.
    X11WithoutComposite,
    /// XWayland, and the portal is measured absent: only X windows are visible, never the desktop.
    XWaylandOnly,
    /// The portal is measured as owned and its source types include windows: the picker chooses.
    Portal,
    /// The portal is measured as owned, but its source types do not include windows. No window
    /// capture is offered through it, and the probe never falls back to a whole screen.
    PortalWithoutWindows,
    /// No X connection and the portal is measured absent: nothing measured can capture.
    None,
    /// The facts are not enough to choose. The reason says what is missing. This is not "None".
    NotDetermined(&'static str),
}

/// What the portal facts say about window capture.
enum PortalWindows {
    Yes,
    NoWindows,
    Absent,
    Unknown(&'static str),
}

fn portal_windows(facts: &SessionFacts) -> PortalWindows {
    match &facts.portal {
        Fact::Measured(PortalFacts {
            owner,
            source_types,
            ..
        }) => match owner {
            NameOwner::NotOwned => PortalWindows::Absent,
            NameOwner::Unknown(reason) => PortalWindows::Unknown(reason),
            NameOwner::Owned => match source_types {
                Fact::Measured(types) if types & SOURCE_TYPE_WINDOW != 0 => PortalWindows::Yes,
                Fact::Measured(_) => PortalWindows::NoWindows,
                Fact::NotTested => PortalWindows::Unknown("portal source types not measured"),
                Fact::Unknown(reason) => PortalWindows::Unknown(reason),
            },
        },
        Fact::NotTested => PortalWindows::Unknown("portal not measured"),
        Fact::Unknown(reason) => PortalWindows::Unknown(reason),
    }
}

/// A Wayland session hint from the environment. It only blocks an X11 claim.
fn wayland_hint(facts: &SessionFacts) -> bool {
    facts.env.wayland_display_set
        || facts
            .env
            .xdg_session_type
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("wayland"))
}

/// The vendor text is never a marker. It blocks an X11 claim when it names XWayland but no marker
/// confirms it (review 30, MF-3b). A real XWayland does not report this vendor.
fn vendor_names_xwayland(vendor: &str) -> bool {
    vendor.to_ascii_lowercase().contains("xwayland")
}

/// RandR outputs can show plain X11 only when the list is non-empty and every name is non-empty
/// (review 30, MF-3a). An empty answer says nothing about XWayland.
fn outputs_confirm_plain(outputs: &Fact<Vec<String>>) -> Result<(), &'static str> {
    match outputs {
        Fact::Measured(names) if names.is_empty() => Err("RandR reported no outputs"),
        Fact::Measured(names) if names.iter().any(String::is_empty) => {
            Err("RandR reported an empty output name")
        }
        Fact::Measured(_) => Ok(()),
        _ => Err("X output names not measured; XWayland cannot be ruled out"),
    }
}

/// The XWayland markers, taken from the extension list and the RandR output names.
fn xwayland_marked(extensions: &[String], outputs: &Fact<Vec<String>>) -> bool {
    extensions.iter().any(|e| e == XWAYLAND_EXTENSION)
        || matches!(outputs, Fact::Measured(names)
            if names.iter().any(|n| n.starts_with(XWAYLAND_OUTPUT_PREFIX)))
}

pub fn decide(facts: &SessionFacts) -> Decision {
    let portal = portal_windows(facts);

    if let Fact::Measured(XOutcome::Opened {
        vendor,
        extensions,
        outputs,
        untrusted,
    }) = &facts.x
    {
        if xwayland_marked(extensions, outputs) {
            return match portal {
                PortalWindows::Yes => Decision::Portal,
                PortalWindows::NoWindows => Decision::PortalWithoutWindows,
                PortalWindows::Absent => Decision::XWaylandOnly,
                PortalWindows::Unknown(_) => {
                    Decision::NotDetermined("XWayland: portal window support not measured")
                }
            };
        }
        if vendor_names_xwayland(vendor) {
            return Decision::NotDetermined(
                "vendor names XWayland without a marker; not classified either way",
            );
        }
        if let Err(reason) = outputs_confirm_plain(outputs) {
            return Decision::NotDetermined(reason);
        }
        if wayland_hint(facts) {
            return Decision::NotDetermined(
                "Wayland session hint without an XWayland marker; not treated as X11",
            );
        }
        if !extensions.iter().any(|e| e == "Composite") {
            return Decision::X11WithoutComposite;
        }
        return if *untrusted {
            Decision::X11Untrusted
        } else {
            Decision::X11
        };
    }

    match portal {
        PortalWindows::Yes => Decision::Portal,
        PortalWindows::NoWindows => Decision::PortalWithoutWindows,
        PortalWindows::Absent => match &facts.x {
            Fact::Measured(XOutcome::Failed(_)) => Decision::None,
            Fact::NotTested => Decision::NotDetermined("no X measurement"),
            Fact::Unknown(_) => Decision::NotDetermined("X answer unknown"),
            Fact::Measured(XOutcome::Opened { .. }) => {
                Decision::NotDetermined("X answer not classified")
            }
        },
        PortalWindows::Unknown(reason) => Decision::NotDetermined(reason),
    }
}
