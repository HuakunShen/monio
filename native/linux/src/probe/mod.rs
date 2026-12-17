//! Session probe (LS-C, design `01` 5.1): facts only.
//!
//! The probe reads the environment and asks an injected [`Source`] for the X and D-Bus facts. It
//! never connects by itself, never starts a service (every D-Bus call carries the no-auto-start
//! flag), never creates a portal session, and never touches a device or a socket on its own.
//! Anything the source does not measure is reported as [`Fact::NotTested`] (or
//! [`Fact::Unknown`] with a reason), never as "unsupported". This crate has no real X or D-Bus
//! source in LS-C; the real ones wait for the private harness (LS-B review, R-03).

pub mod decide;
pub mod facts;
pub mod source;

pub use decide::{Decision, decide};
pub use facts::{EnvFacts, Fact, NameOwner, PortalFacts, SessionFacts, XOutcome};
pub use source::{DbusCall, DbusReply, EnvSource, PORTAL_NAME, Source};

/// Gather the facts from `source`. Calls only the source's read methods.
pub fn probe(source: &dyn Source) -> SessionFacts {
    let env = EnvFacts {
        xdg_session_type: source
            .env_os("XDG_SESSION_TYPE")
            .map(|v| v.to_string_lossy().into_owned()),
        wayland_display_set: is_set(source.env_os("WAYLAND_DISPLAY")),
        display_set: is_set(source.env_os("DISPLAY")),
    };
    let x = match source.x_probe() {
        Some(outcome) => Fact::Measured(outcome),
        None => Fact::NotTested,
    };
    let portal = match source.dbus_call(&DbusCall::name_has_owner(PORTAL_NAME)) {
        None => Fact::NotTested,
        Some(Err(reason)) => Fact::Unknown(reason),
        Some(Ok(reply)) => {
            let owner = match reply {
                DbusReply::Bool(true) => NameOwner::Owned,
                DbusReply::Bool(false) => NameOwner::NotOwned,
                DbusReply::U32(_) => NameOwner::Unknown("NameHasOwner returned a number"),
            };
            // Property reads happen only when the name already has an owner.
            let (version, types) = if owner == NameOwner::Owned {
                (
                    read_u32(source, DbusCall::screencast_property("version")),
                    read_u32(
                        source,
                        DbusCall::screencast_property("AvailableSourceTypes"),
                    ),
                )
            } else {
                (Fact::NotTested, Fact::NotTested)
            };
            Fact::Measured(PortalFacts {
                owner,
                screencast_version: version,
                source_types: types,
            })
        }
    };
    SessionFacts { env, x, portal }
}

fn read_u32(source: &dyn Source, call: DbusCall) -> Fact<u32> {
    match source.dbus_call(&call) {
        None => Fact::NotTested,
        Some(Err(reason)) => Fact::Unknown(reason),
        Some(Ok(DbusReply::U32(v))) => Fact::Measured(v),
        Some(Ok(_)) => Fact::Unknown("unexpected property type"),
    }
}

/// A variable counts as set when it exists and is not empty, whatever its bytes are (review 30, CD-5).
fn is_set(value: Option<std::ffi::OsString>) -> bool {
    value.is_some_and(|v| !v.is_empty())
}
