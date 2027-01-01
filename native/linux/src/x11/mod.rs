#![cfg(target_os = "linux")]
//! X11 window capture provider (P2, design `01`): one real window through XComposite, XDamage and
//! MIT-SHM, served to the host as a [`monio_native_core::capture::Provider`].
//!
//! Refusals (never a prompt, never a guess):
//! - no display, or the server cannot be reached: [`Refusal::ConnectFailed`] / [`Refusal::NoDisplay`];
//! - the session probe (LS-C rules) does not say "plain X11" (a Wayland clue, XWayland markers,
//!   unmeasured outputs): [`Refusal::NotPlainX11`]. XWayland is refused until the portal path exists;
//! - no Composite extension: [`Refusal::CompositeMissing`];
//! - a pixel layout other than 32-bit little-endian BGRX with 8-bit RGB masks: [`Refusal::PixelFormat`].
//!
//! The X server has no per-app consent: Monio's own approval policy is the only gate. The provider
//! therefore reports `screen.read` as granted with evidence `osQuery` (the connection works) and
//! never claims anything it does not implement.

#[cfg(feature = "annotation")]
pub mod annotation;
mod capture;
#[cfg(feature = "display")]
pub mod display;
pub mod encode;
mod session;
mod shm;
mod windows;

#[cfg(feature = "annotation")]
pub use annotation::X11AnnotationProvider;
#[cfg(feature = "display")]
pub use display::{X11DisplayOptions, X11DisplayProvider};

use monio_native_core::capture::{Provider, Sink, SourceDesc};
use monio_native_core::error::{ErrorCode, RpcError};
use monio_native_core::permissions::{Evidence, State, Status};
use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt, Setup, Window};
use x11rb::rust_connection::RustConnection;

#[derive(Debug, Clone)]
pub struct X11Options {
    /// X display (`:N`). `None` reads `DISPLAY`.
    pub display: Option<String>,
    /// Send full-resolution frames. They are usually larger than one control frame and are only
    /// readable through the data channel. Without it, a frame is halved until its PNG fits 150 000 bytes.
    pub full: bool,
    /// Read pictures through MIT-SHM when the server supports it (core `GetImage` otherwise).
    pub use_shm: bool,
    pub max_fps: u32,
}

impl Default for X11Options {
    fn default() -> Self {
        Self {
            display: None,
            full: false,
            use_shm: true,
            max_fps: 30,
        }
    }
}

/// Why the provider cannot be offered. `code()` is a stable upper-case string for logs and tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    NoDisplay,
    ConnectFailed(String),
    NotPlainX11(String),
    CompositeMissing,
    PixelFormat(String),
}

impl Refusal {
    pub fn code(&self) -> &'static str {
        match self {
            Refusal::NoDisplay => "NO_DISPLAY",
            Refusal::ConnectFailed(_) => "X_CONNECT_FAILED",
            Refusal::NotPlainX11(_) => "NOT_PLAIN_X11",
            Refusal::CompositeMissing => "COMPOSITE_MISSING",
            Refusal::PixelFormat(_) => "UNSUPPORTED_PIXEL_FORMAT",
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::NoDisplay => write!(f, "{}: DISPLAY is not set", self.code()),
            Refusal::ConnectFailed(m) | Refusal::NotPlainX11(m) | Refusal::PixelFormat(m) => {
                write!(f, "{}: {m}", self.code())
            }
            Refusal::CompositeMissing => {
                write!(
                    f,
                    "{}: the X server has no Composite extension",
                    self.code()
                )
            }
        }
    }
}

impl std::error::Error for Refusal {}

/// Counters that tests read to prove which read path really ran.
#[derive(Default)]
pub struct Stats {
    pub shm_frames: AtomicU64,
    pub core_frames: AtomicU64,
}

struct Ctl {
    conn: RustConnection,
    root: Window,
    at: windows::Atoms,
}

impl Ctl {
    fn open(display: &str) -> Option<Self> {
        let (conn, screen) = x11rb::connect(Some(display)).ok()?;
        let root = conn.setup().roots[screen].root;
        let at = windows::Atoms::intern(&conn).ok()?;
        Some(Self { conn, root, at })
    }
    fn alive(&self) -> bool {
        self.conn
            .get_input_focus()
            .ok()
            .is_some_and(|c| c.reply().is_ok())
    }
}

struct Seen {
    fingerprint: String,
    incarnation: u64,
    size: [u32; 2],
    revision: u64,
}

#[derive(Default)]
struct Tracker {
    next_inc: u64,
    seen: HashMap<Window, Seen>,
}

pub struct X11Provider {
    display: String,
    opts: X11Options,
    stats: Arc<Stats>,
    ctl: Mutex<Option<Ctl>>,
    tracker: Mutex<Tracker>,
}

impl X11Provider {
    /// Measure the session, apply the probe rules and the pixel-format check. `Err` is a typed refusal.
    pub fn connect(opts: X11Options) -> Result<Self, Refusal> {
        let display = match &opts.display {
            Some(d) => d.clone(),
            None => std::env::var("DISPLAY")
                .ok()
                .filter(|d| !d.is_empty())
                .ok_or(Refusal::NoDisplay)?,
        };
        session::admit(&display)?;
        Ok(Self {
            display,
            opts,
            stats: Arc::new(Stats::default()),
            ctl: Mutex::new(None),
            tracker: Mutex::new(Tracker {
                next_inc: 1,
                ..Default::default()
            }),
        })
    }

    pub fn stats(&self) -> Arc<Stats> {
        self.stats.clone()
    }

    pub fn display(&self) -> &str {
        &self.display
    }

    /// A control connection that answers; reconnects once if the old one died.
    fn with_ctl<R>(&self, f: impl FnOnce(&Ctl) -> R) -> Option<R> {
        let mut g = self.ctl.lock().unwrap_or_else(|e| e.into_inner());
        if g.as_ref().is_none_or(|c| !c.alive()) {
            *g = Ctl::open(&self.display);
        }
        g.as_ref().map(f)
    }
}

/// The pixel layout this provider reads: LSB-first, 32 bits per pixel for the window's depth, and a
/// visual with 8-bit RGB masks `0xff0000 / 0xff00 / 0xff`.
pub(crate) fn check_window_format(
    setup: &Setup,
    screen: usize,
    visual: u32,
    depth: u8,
) -> Result<(), String> {
    use x11rb::protocol::xproto::ImageOrder;
    if setup.image_byte_order != ImageOrder::LSB_FIRST {
        return Err("server pixel byte order is not little-endian".into());
    }
    let fmt = setup
        .pixmap_formats
        .iter()
        .find(|f| f.depth == depth)
        .ok_or_else(|| format!("no pixmap format for depth {depth}"))?;
    if fmt.bits_per_pixel != 32 || fmt.scanline_pad != 32 {
        return Err(format!(
            "depth {depth} uses {} bits per pixel, pad {}; only 32/32 is read",
            fmt.bits_per_pixel, fmt.scanline_pad
        ));
    }
    let ok = setup
        .roots
        .get(screen)
        .into_iter()
        .flat_map(|r| r.allowed_depths.iter())
        .filter(|d| d.depth == depth)
        .flat_map(|d| d.visuals.iter())
        .any(|v| {
            v.visual_id == visual
                && v.red_mask == 0xff0000
                && v.green_mask == 0xff00
                && v.blue_mask == 0xff
        });
    if ok {
        Ok(())
    } else {
        Err("the window's visual does not have 8-bit RGB masks 0xff0000/0xff00/0xff".into())
    }
}

fn status(cap: &str, supported: bool, state: State, evidence: Evidence) -> Status {
    Status {
        capability: cap.into(),
        supported,
        state,
        evidence,
        owner: None,
        can_request: false,
        next_actions: vec![],
    }
}

impl Provider for X11Provider {
    fn name(&self) -> &'static str {
        "x11"
    }
    fn is_simulated(&self) -> bool {
        false
    }
    fn payload_format(&self) -> &'static str {
        "image/png"
    }
    fn check_permission(&self, capability: &str) -> Option<Status> {
        let implemented = matches!(
            capability,
            "screen.read" | "metadata.list" | "target.select"
        );
        if !implemented {
            // Not something this provider can do at all: say so, do not leave it to the generic probe.
            return Some(status(
                capability,
                false,
                State::Unsupported,
                Evidence::Inferred,
            ));
        }
        let alive = self.with_ctl(|c| c.alive()).unwrap_or(false);
        Some(if alive {
            status(capability, true, State::Granted, Evidence::OsQuery)
        } else {
            status(capability, true, State::Unknown, Evidence::Unknown)
        })
    }
    fn list(&self) -> Vec<SourceDesc> {
        let Some(found) = self.with_ctl(|c| windows::enumerate(&c.conn, &c.at, c.root)) else {
            return vec![]; // X server unreachable: no windows (captures get reaped), not a stale list
        };
        let mut t = self.tracker.lock().unwrap_or_else(|e| e.into_inner());
        let live: Vec<Window> = found.iter().map(|w| w.id).collect();
        t.seen.retain(|id, _| live.contains(id));
        let mut out = Vec::with_capacity(found.len());
        for w in found {
            let fresh = match t.seen.get(&w.id) {
                Some(s) => s.fingerprint != w.fingerprint,
                None => true,
            };
            if fresh {
                // A new window, or the same XID now belonging to another client: a new incarnation.
                let inc = t.next_inc;
                t.next_inc += 1;
                t.seen.insert(
                    w.id,
                    Seen {
                        fingerprint: w.fingerprint.clone(),
                        incarnation: inc,
                        size: w.size,
                        revision: 1,
                    },
                );
            }
            let s = t.seen.get_mut(&w.id).expect("just inserted");
            if s.size != w.size {
                s.size = w.size;
                s.revision += 1;
            }
            out.push(SourceDesc {
                id: format!("{:x}", w.id),
                incarnation: s.incarnation,
                app: w.app,
                title: w.title,
                size: w.size,
                geometry_revision: s.revision,
                pid: None,
                proc_start_time: None,
            });
        }
        out
    }
    fn start(
        &self,
        id: &str,
        incarnation: u64,
        sink: Sink,
    ) -> Result<Box<dyn Any + Send>, RpcError> {
        let stale = |m: &str| {
            RpcError::new(ErrorCode::StaleTarget, "capture.start", m).next("targets.list")
        };
        let win = u32::from_str_radix(id, 16).map_err(|_| stale("not an X window id"))?;
        // Re-read the list: the window must still exist as the same incarnation (XID reuse).
        if !self
            .list()
            .iter()
            .any(|d| d.id == id && d.incarnation == incarnation)
        {
            return Err(stale("window is gone or was replaced"));
        }
        let guard = capture::start(&self.display, &self.opts, self.stats.clone(), win, sink)?;
        Ok(Box::new(guard))
    }
}
