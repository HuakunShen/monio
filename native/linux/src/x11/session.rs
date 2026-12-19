//! Measure the X server and decide whether this provider may be offered, with the LS-C probe rules.

use super::Refusal;
use crate::probe::{self, DbusCall, DbusReply, Decision, EnvSource, Fact, Source, XOutcome};
use x11rb::connection::Connection;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::ConnectionExt as _;

/// Environment from the real process, X measured by a real connection, no D-Bus (no portal call is made).
struct RealSource {
    x: XOutcome,
}

impl Source for RealSource {
    fn env_os(&self, name: &str) -> Option<std::ffi::OsString> {
        EnvSource.env_os(name)
    }
    fn x_probe(&self) -> Option<XOutcome> {
        Some(self.x.clone())
    }
    fn dbus_call(&self, _call: &DbusCall) -> Option<Result<DbusReply, &'static str>> {
        None
    }
}

fn measure(
    display: &str,
) -> (
    XOutcome,
    Option<(x11rb::rust_connection::RustConnection, usize)>,
) {
    let (conn, screen) = match x11rb::connect(Some(display)) {
        Ok(c) => c,
        Err(e) => return (XOutcome::Failed(e.to_string()), None),
    };
    let vendor = String::from_utf8_lossy(&conn.setup().vendor).into_owned();
    let extensions: Vec<String> = conn
        .list_extensions()
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| {
            r.names
                .iter()
                .map(|n| String::from_utf8_lossy(&n.name).into_owned())
                .collect()
        })
        .unwrap_or_default();
    let outputs = if extensions.iter().any(|e| e == "RANDR") {
        let root = conn.setup().roots[screen].root;
        match randr_outputs(&conn, root) {
            Some(v) => Fact::Measured(v),
            None => Fact::Unknown("RandR output names could not be read"),
        }
    } else {
        Fact::Unknown("no RANDR extension")
    };
    (
        XOutcome::Opened {
            vendor,
            extensions,
            outputs,
            // The SECURITY extension is not queried: an untrusted connection is not detected here.
            untrusted: false,
        },
        Some((conn, screen)),
    )
}

fn randr_outputs(conn: &x11rb::rust_connection::RustConnection, root: u32) -> Option<Vec<String>> {
    let res = conn
        .randr_get_screen_resources_current(root)
        .ok()?
        .reply()
        .ok()?;
    let mut names = Vec::new();
    for o in res.outputs {
        let info = conn.randr_get_output_info(o, 0).ok()?.reply().ok()?;
        names.push(String::from_utf8_lossy(&info.name).into_owned());
    }
    Some(names)
}

/// `Ok` only for plain X11 with Composite and a readable pixel layout.
pub(crate) fn admit(display: &str) -> Result<(), Refusal> {
    admit_plain_x11(display, true, true)
}

/// Plain-X11 gate shared by window capture, display snapshot, and annotation overlay.
/// Explicitly refuses Wayland hints, XWayland markers, untrusted connections, and
/// undetermined sessions via [`probe::decide`].
pub(crate) fn admit_plain_x11(
    display: &str,
    require_composite: bool,
    require_pixel_format: bool,
) -> Result<(), Refusal> {
    let (x, conn) = measure(display);
    if let XOutcome::Failed(e) = &x {
        return Err(Refusal::ConnectFailed(e.clone()));
    }
    let facts = probe::probe(&RealSource { x });
    match probe::decide(&facts) {
        Decision::X11 => {}
        Decision::X11WithoutComposite if !require_composite => {}
        Decision::X11WithoutComposite => return Err(Refusal::CompositeMissing),
        Decision::X11Untrusted => {
            return Err(Refusal::NotPlainX11("untrusted X connection".into()));
        }
        Decision::XWaylandOnly => {
            return Err(Refusal::NotPlainX11(
                "XWayland: Wayland-native windows are not visible here; the portal path is not built".into(),
            ));
        }
        Decision::Portal | Decision::PortalWithoutWindows | Decision::None => {
            return Err(Refusal::NotPlainX11(format!(
                "session probe: {:?}",
                probe::decide(&facts)
            )));
        }
        Decision::NotDetermined(reason) => return Err(Refusal::NotPlainX11(reason.into())),
    }
    if require_pixel_format {
        let (conn, screen) = conn.expect("connection exists when the outcome is Opened");
        let root = &conn.setup().roots[screen];
        super::check_window_format(conn.setup(), screen, root.root_visual, root.root_depth)
            .map_err(Refusal::PixelFormat)?;
    }
    Ok(())
}
