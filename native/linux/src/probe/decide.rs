//! Turns facts into a decision (design `01` 5.1 table). Measured facts decide. Environment clues
//! never do. An unmeasured or unknown fact gives `NotDetermined`, never `None`.

use super::facts::{Fact, NameOwner, SessionFacts, XOutcome};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Plain X server, Composite present, trusted connection. `screen.read` can be offered; the
    /// X server has no system permission (Monio's own approval is the only gate).
    X11,
    /// As `X11`, but the connection is untrusted: offer only with a visible warning.
    X11Untrusted,
    /// Plain X server without Composite: no window capture is claimed.
    X11WithoutComposite,
    /// XWayland, and the portal has no owner: only X windows are visible, never the desktop.
    XWaylandOnly,
    /// The portal has an owner: the picker chooses (portal provider).
    Portal,
    /// No X connection and the portal has no owner: nothing measured can capture.
    None,
    /// The facts are not enough to choose. The reason says what is missing. This is not "None".
    NotDetermined(&'static str),
}

pub fn decide(facts: &SessionFacts) -> Decision {
    let portal_owner = match &facts.portal {
        Fact::Measured(p) => Some(&p.owner),
        _ => None,
    };
    let portal_owned = matches!(portal_owner, Some(NameOwner::Owned));
    let portal_not_owned = matches!(portal_owner, Some(NameOwner::NotOwned));

    if let Fact::Measured(XOutcome::Opened {
        vendor,
        extensions,
        untrusted,
    }) = &facts.x
    {
        if vendor.contains("XWayland") {
            if portal_owned {
                return Decision::Portal;
            }
            if portal_not_owned {
                return Decision::XWaylandOnly;
            }
            return Decision::NotDetermined("XWayland: the portal owner is not measured");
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

    if portal_owned {
        return Decision::Portal;
    }
    match (&facts.x, portal_not_owned) {
        (Fact::Measured(XOutcome::Failed(_)), true) => Decision::None,
        (Fact::NotTested, _) => Decision::NotDetermined("no X measurement"),
        (Fact::Unknown(_), _) => Decision::NotDetermined("X answer unknown"),
        (Fact::Measured(XOutcome::Failed(_)), false) => {
            Decision::NotDetermined("X failed and the portal owner is not measured")
        }
        (Fact::Measured(_), _) => Decision::NotDetermined("portal owner not measured"),
    }
}
