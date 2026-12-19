//! One physical window capture: XComposite (automatic redirection, so the window keeps painting on
//! screen and its picture is kept even while covered or partly off-screen), XDamage to know when to
//! read, and MIT-SHM (`GetImage` into shared memory) with a core `GetImage` fallback.
//!
//! The capture has its own X connection. Closing it (guard dropped, thread ended, process killed)
//! makes the server undo the redirect and the damage object, so nothing is left behind.

use super::encode;
use super::shm::ShmSeg;
use super::{Stats, X11Options};
use monio_native_core::capture::{RawFrame, Sink};
use monio_native_core::error::{ErrorCode, RpcError};
use std::os::fd::AsRawFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    self, ChangeWindowAttributesAux, ConnectionExt, EventMask, ImageFormat, Window,
};
use x11rb::protocol::{composite, damage, shm};
use x11rb::rust_connection::RustConnection;

/// Larger windows are refused (raw BGRX bytes): 4096 x 4096.
const MAX_RAW_BYTES: usize = 64 * 1024 * 1024;
/// A static window still re-sends its last picture this often, so a subscriber that joins later
/// gets a frame without waiting for the window to change.
const IDLE_RESEND: Duration = Duration::from_millis(500);
const POLL_SLICE: Duration = Duration::from_millis(100);

fn unsupported(msg: impl Into<String>) -> RpcError {
    RpcError::new(ErrorCode::Unsupported, "capture.start", msg)
}

/// Stops and joins the capture thread when dropped.
pub(crate) struct Guard {
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

#[allow(clippy::result_large_err)]
pub(crate) fn start(
    display: &str,
    opts: &X11Options,
    stats: Arc<Stats>,
    win: Window,
    sink: Sink,
) -> Result<Guard, RpcError> {
    let mut cap = Capturer::new(display, opts, stats, win)?;
    let stop = Arc::new(AtomicBool::new(false));
    let s2 = stop.clone();
    let join = std::thread::Builder::new()
        .name("monio-x11-capture".into())
        .spawn(move || cap.run(&s2, &sink))
        .map_err(|e| unsupported(format!("cannot start capture thread: {e}")))?;
    Ok(Guard {
        stop,
        join: Some(join),
    })
}

struct Last {
    payload: Arc<[u8]>,
    size: [u32; 2],
}

struct Capturer {
    conn: RustConnection,
    win: Window,
    damage: damage::Damage,
    shm: Option<ShmSeg>,
    shm_ok: bool,
    full: bool,
    min_interval: Duration,
    stats: Arc<Stats>,
    geometry_rev: u64,
    window_size: [u16; 2],
    seq: u64,
    last: Option<Last>,
}

impl Capturer {
    #[allow(clippy::result_large_err)]
    fn new(
        display: &str,
        opts: &X11Options,
        stats: Arc<Stats>,
        win: Window,
    ) -> Result<Self, RpcError> {
        let (conn, screen) = x11rb::connect(Some(display))
            .map_err(|e| unsupported(format!("cannot connect to the X server: {e}")))?;
        let x = |e: &dyn std::fmt::Display| unsupported(format!("X request failed: {e}"));
        let setup = conn.setup();
        // The window must be viewable and use a visual whose pixels we can read.
        let attrs = conn
            .get_window_attributes(win)
            .map_err(|e| x(&e))?
            .reply()
            .map_err(|_| {
                RpcError::new(ErrorCode::StaleTarget, "capture.start", "window is gone")
                    .next("targets.list")
            })?;
        if attrs.map_state != xproto::MapState::VIEWABLE {
            return Err(RpcError::new(
                ErrorCode::StaleTarget,
                "capture.start",
                "window is not viewable",
            )
            .next("targets.list"));
        }
        let geom = conn
            .get_geometry(win)
            .map_err(|e| x(&e))?
            .reply()
            .map_err(|e| x(&e))?;
        super::check_window_format(setup, screen, attrs.visual, geom.depth)
            .map_err(|m| unsupported(format!("UNSUPPORTED_PIXEL_FORMAT: {m}")))?;
        let size = [geom.width, geom.height];
        if usize::from(size[0]) * usize::from(size[1]) * 4 > MAX_RAW_BYTES {
            return Err(RpcError::new(
                ErrorCode::ResourceLimit,
                "capture.start",
                "window is larger than 4096x4096",
            ));
        }

        composite::query_version(&conn, 0, 4)
            .map_err(|e| x(&e))?
            .reply()
            .map_err(|e| unsupported(format!("COMPOSITE_MISSING: {e}")))?;
        damage::query_version(&conn, 1, 1)
            .map_err(|e| x(&e))?
            .reply()
            .map_err(|e| unsupported(format!("DAMAGE_MISSING: {e}")))?;
        // Automatic: the server keeps painting the window on screen; we only read its picture.
        composite::redirect_window(&conn, win, composite::Redirect::AUTOMATIC)
            .map_err(|e| x(&e))?
            .check()
            .map_err(|e| x(&e))?;
        xproto::change_window_attributes(
            &conn,
            win,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY),
        )
        .map_err(|e| x(&e))?;
        let damage_id = conn.generate_id().map_err(|e| x(&e))?;
        damage::create(&conn, damage_id, win, damage::ReportLevel::NON_EMPTY)
            .map_err(|e| x(&e))?
            .check()
            .map_err(|e| x(&e))?;

        let shm_ok = opts.use_shm
            && conn
                .extension_information(shm::X11_EXTENSION_NAME)
                .ok()
                .flatten()
                .is_some()
            && shm::query_version(&conn)
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some_and(|v| (v.major_version, v.minor_version) >= (1, 2));
        conn.flush().map_err(|e| x(&e))?;
        Ok(Self {
            conn,
            win,
            damage: damage_id,
            shm: None,
            shm_ok,
            full: opts.full,
            min_interval: Duration::from_secs_f64(1.0 / f64::from(opts.max_fps.clamp(1, 60))),
            stats,
            geometry_rev: 1,
            window_size: size,
            seq: 0,
            last: None,
        })
    }

    fn run(&mut self, stop: &AtomicBool, sink: &Sink) {
        let mut dirty = true;
        let mut hidden = false;
        let mut last_capture: Option<Instant> = None;
        let mut last_emit = Instant::now();
        while !stop.load(Ordering::SeqCst) {
            loop {
                match self.conn.poll_for_event() {
                    Ok(Some(Event::DamageNotify(_))) => dirty = true,
                    Ok(Some(Event::DestroyNotify(e))) if e.window == self.win => return,
                    Ok(Some(Event::UnmapNotify(e))) if e.window == self.win => hidden = true,
                    Ok(Some(Event::MapNotify(e))) if e.window == self.win => {
                        hidden = false;
                        dirty = true;
                    }
                    Ok(Some(Event::ConfigureNotify(e))) if e.window == self.win => dirty = true,
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(_) => return, // connection lost
                }
            }
            let now = Instant::now();
            let due = last_capture.is_none_or(|t| now.duration_since(t) >= self.min_interval);
            if dirty && !hidden && due {
                dirty = false;
                last_capture = Some(now);
                match self.grab() {
                    Grab::Frame(frame) => {
                        last_emit = Instant::now();
                        sink(frame);
                        continue;
                    }
                    Grab::Same => {
                        last_emit = Instant::now();
                        continue;
                    }
                    Grab::Gone => return,
                    Grab::Skip => {
                        dirty = true; // transient: try again after the rate limit
                        continue;
                    }
                }
            }
            if !dirty && !hidden && now.duration_since(last_emit) >= IDLE_RESEND {
                if let Some(l) = &self.last {
                    self.seq += 1;
                    sink(RawFrame {
                        seq: self.seq,
                        captured_at: Instant::now(),
                        pixel_size: l.size,
                        geometry_revision: self.geometry_rev,
                        payload: l.payload.clone(),
                    });
                }
                last_emit = Instant::now();
                continue;
            }
            // Sleep until the next thing could happen: more events, the rate limit, or the idle resend.
            let mut wait = POLL_SLICE;
            if dirty && !hidden && !due {
                wait = wait.min(
                    self.min_interval
                        .saturating_sub(now.duration_since(last_capture.unwrap())),
                );
            }
            self.wait_readable(wait.max(Duration::from_millis(1)));
        }
    }

    fn wait_readable(&self, timeout: Duration) {
        let mut p = libc::pollfd {
            fd: self.conn.stream().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd; a signal or error just returns early and the loop retries.
        unsafe { libc::poll(&mut p, 1, timeout.as_millis() as libc::c_int) };
    }

    fn grab(&mut self) -> Grab {
        let started = Instant::now();
        // Clear the damage first: anything that changes while we read marks the window dirty again.
        let _ = damage::subtract(&self.conn, self.damage, x11rb::NONE, x11rb::NONE);
        let Ok(geom) = self
            .conn
            .get_geometry(self.win)
            .map_err(|_| ())
            .and_then(|c| c.reply().map_err(|_| ()))
        else {
            return Grab::Gone;
        };
        let (w, h) = (usize::from(geom.width), usize::from(geom.height));
        if w == 0 || h == 0 || w * h * 4 > MAX_RAW_BYTES {
            return Grab::Skip;
        }
        if [geom.width, geom.height] != self.window_size {
            self.window_size = [geom.width, geom.height];
            self.geometry_rev += 1;
        }
        let Ok(pixmap) = self.conn.generate_id() else {
            return Grab::Gone;
        };
        // The named pixmap is only valid while the window keeps its size and stays mapped, so it is
        // taken fresh for every read and freed right after.
        let named = composite::name_window_pixmap(&self.conn, self.win, pixmap)
            .map_err(|_| ())
            .and_then(|c| c.check().map_err(|_| ()));
        if named.is_err() {
            return Grab::Skip; // unmapped or resized under us: the next event retries
        }
        let bgrx = self.read_pixmap(pixmap, w, h);
        let _ = xproto::free_pixmap(&self.conn, pixmap);
        let _ = self.conn.flush();
        let Some((data, stride)) = bgrx else {
            return Grab::Skip;
        };
        let rgb = encode::bgrx_to_rgb(&data, w, h, stride);
        let limit = (!self.full).then_some(encode::CONTROL_FIT_BYTES);
        let Ok((png, size)) = encode::fit_png(rgb, w, h, limit) else {
            return Grab::Skip;
        };
        if self.last.as_ref().is_some_and(|l| *l.payload == *png) {
            return Grab::Same;
        }
        let payload: Arc<[u8]> = Arc::from(png);
        self.last = Some(Last {
            payload: payload.clone(),
            size,
        });
        self.seq += 1;
        Grab::Frame(RawFrame {
            seq: self.seq,
            captured_at: started,
            pixel_size: size,
            geometry_revision: self.geometry_rev,
            payload,
        })
    }

    /// The BGRX bytes of the pixmap and the row stride.
    fn read_pixmap(
        &mut self,
        pixmap: xproto::Pixmap,
        w: usize,
        h: usize,
    ) -> Option<(Vec<u8>, usize)> {
        let len = w * h * 4;
        if self.shm_ok {
            if self.shm.as_ref().is_none_or(|s| s.cap < len) {
                if let Some(old) = self.shm.take() {
                    old.detach(&self.conn);
                }
                match ShmSeg::create(&self.conn, len.max(64 * 1024)) {
                    Ok(s) => self.shm = Some(s),
                    Err(_) => self.shm_ok = false,
                }
            }
            if let Some(seg) = &self.shm {
                let r = shm::get_image(
                    &self.conn,
                    pixmap,
                    0,
                    0,
                    w as u16,
                    h as u16,
                    !0,
                    ImageFormat::Z_PIXMAP.into(),
                    seg.seg,
                    0,
                )
                .ok()
                .and_then(|c| c.reply().ok());
                match r {
                    Some(reply) if reply.size as usize >= len => {
                        self.stats.shm_frames.fetch_add(1, Ordering::Relaxed);
                        return Some((seg.bytes(len).to_vec(), w * 4));
                    }
                    Some(_) => return None,
                    None => {
                        // The segment is not usable (or the pixmap vanished): fall back for this and later reads.
                        self.shm_ok = false;
                    }
                }
            }
        }
        let reply = xproto::get_image(
            &self.conn,
            ImageFormat::Z_PIXMAP,
            pixmap,
            0,
            0,
            w as u16,
            h as u16,
            !0,
        )
        .ok()?
        .reply()
        .ok()?;
        if reply.data.len() < len {
            return None;
        }
        self.stats.core_frames.fetch_add(1, Ordering::Relaxed);
        Some((reply.data, w * 4))
    }
}

enum Grab {
    Frame(RawFrame),
    /// Damage reported but the picture is byte-identical to the last one.
    Same,
    /// Nothing usable this time (unmapped, resized, transient X error); try again on the next event.
    Skip,
    /// The window or the connection is gone: the capture ends.
    Gone,
}
