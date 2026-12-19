//! The only way the probe reaches the outside world: an injected [`Source`]. The crate ships one
//! real implementation, [`EnvSource`], which reads environment variables and nothing else.

pub const PORTAL_NAME: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL_SCREENCAST: &str = "org.freedesktop.portal.ScreenCast";

/// One D-Bus call the probe wants to make. The no-auto-start flag is always set: there is no
/// constructor that clears it, so a call can never start a service by activation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbusCall {
    destination: &'static str,
    path: &'static str,
    interface: &'static str,
    member: &'static str,
    args: Vec<String>,
    no_auto_start: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DbusReply {
    Bool(bool),
    U32(u32),
}

impl DbusCall {
    pub fn name_has_owner(name: &str) -> Self {
        Self {
            destination: "org.freedesktop.DBus",
            path: "/org/freedesktop/DBus",
            interface: "org.freedesktop.DBus",
            member: "NameHasOwner",
            args: vec![name.to_string()],
            no_auto_start: true,
        }
    }

    /// `org.freedesktop.DBus.Properties.Get` on the ScreenCast interface of the portal.
    pub fn screencast_property(property: &str) -> Self {
        Self {
            destination: PORTAL_NAME,
            path: PORTAL_PATH,
            interface: "org.freedesktop.DBus.Properties",
            member: "Get",
            args: vec![PORTAL_SCREENCAST.to_string(), property.to_string()],
            no_auto_start: true,
        }
    }

    pub fn destination(&self) -> &str {
        self.destination
    }
    pub fn path(&self) -> &str {
        self.path
    }
    pub fn member(&self) -> &str {
        self.member
    }
    pub fn interface(&self) -> &str {
        self.interface
    }
    pub fn args(&self) -> &[String] {
        &self.args
    }
    pub fn no_auto_start(&self) -> bool {
        self.no_auto_start
    }
}

/// What the probe asks of the outside world. `None` from an X or D-Bus method means "this source
/// does not test that"; the probe then reports `NotTested`.
pub trait Source {
    /// An environment variable (read only).
    fn env_os(&self, name: &str) -> Option<std::ffi::OsString>;
    /// An X connection outcome, or `None` when this source makes no X connection.
    fn x_probe(&self) -> Option<crate::probe::facts::XOutcome>;
    /// A D-Bus call with the no-auto-start flag, or `None` when this source makes no D-Bus call.
    fn dbus_call(&self, call: &DbusCall) -> Option<Result<DbusReply, &'static str>>;
}

/// The only real source in LS-C: environment variables, read with `std::env::var_os`, so a value that is not UTF-8 still counts as set.
pub struct EnvSource;

impl Source for EnvSource {
    fn env_os(&self, name: &str) -> Option<std::ffi::OsString> {
        std::env::var_os(name)
    }
    fn x_probe(&self) -> Option<crate::probe::facts::XOutcome> {
        None
    }
    fn dbus_call(&self, _call: &DbusCall) -> Option<Result<DbusReply, &'static str>> {
        None
    }
}
