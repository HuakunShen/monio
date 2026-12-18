//! Linux X11 display screenshot & binary snapshot provider (S1-S3, group `display`).
//!
//! Enumerates active displays via XRandR (`GetMonitors` -> active CRTCs -> root screen fallback),
//! enforces the plain-X11 session gate (explicitly refusing Wayland and XWayland), and captures
//! display-local pixel regions via MIT-SHM (`XShmGetImage`) with automatic core `GetImage` fallback.
//!
//! - `capture()`: inline PNG/JPEG respecting `max_bytes` (preserving the 180 KiB legacy limit).
//! - `snapshot()`: full-resolution `display.snapshot.v1` delivering opaque `bgra8-premul` or
//!   lossless `png` up to `MAX_SNAPSHOT_BYTES` (160 MiB).

// RpcError is intentionally a rich, flat struct; error paths are cold.
#![allow(clippy::result_large_err)]

use super::encode;
use super::session;
use super::shm::ShmSeg;
use super::{Refusal, Stats};
use monio_native_core::display::{
    DisplayInfo, DisplayProvider, Format, MAX_SNAPSHOT_BYTES, Region, Shot, SnapshotBuffer,
    SnapshotEncoding,
};
use monio_native_core::error::{ErrorCode, RpcError};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::shm;
use x11rb::protocol::xproto::{self, ConnectionExt as _, ImageFormat, Window};
use x11rb::rust_connection::RustConnection;

/// Largest cached MIT-SHM segment kept between calls (8 MiB). Larger one-shot snapshots
/// allocate a temporary SHM segment and detach it immediately after reading.
const SHM_CACHE_MAX_BYTES: usize = 8 * 1024 * 1024;
/// Maximum payload per core `GetImage` strip (8 MiB) so large snapshots never hit reply limits.
const CORE_STRIP_MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct X11DisplayOptions {
    /// X display (`:N`). `None` reads `DISPLAY`.
    pub display: Option<String>,
    /// Read pixels through MIT-SHM when the server supports it (core `GetImage` otherwise).
    pub use_shm: bool,
}

impl Default for X11DisplayOptions {
    fn default() -> Self {
        Self {
            display: None,
            use_shm: true,
        }
    }
}

struct DisplayConn {
    conn: RustConnection,
    screen: usize,
    root: Window,
    shm_ok: bool,
    shm: Option<ShmSeg>,
}

impl DisplayConn {
    fn open(display: &str, use_shm: bool) -> Result<Self, String> {
        let (conn, screen) = x11rb::connect(Some(display)).map_err(|e| e.to_string())?;
        let root_screen = conn
            .setup()
            .roots
            .get(screen)
            .ok_or_else(|| "invalid X11 screen index".to_string())?;
        let root = root_screen.root;
        super::check_window_format(
            conn.setup(),
            screen,
            root_screen.root_visual,
            root_screen.root_depth,
        )?;
        let shm_ok = use_shm
            && conn
                .extension_information(shm::X11_EXTENSION_NAME)
                .ok()
                .flatten()
                .is_some()
            && shm::query_version(&conn)
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some_and(|v| (v.major_version, v.minor_version) >= (1, 2));
        Ok(Self {
            conn,
            screen,
            root,
            shm_ok,
            shm: None,
        })
    }

    fn alive(&self) -> bool {
        self.conn
            .get_input_focus()
            .ok()
            .is_some_and(|c| c.reply().is_ok())
    }

    fn root_size(&self) -> Result<(u32, u32), String> {
        let geom = self
            .conn
            .get_geometry(self.root)
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| e.to_string())?;
        Ok((u32::from(geom.width), u32::from(geom.height)))
    }

    fn read_root_bgrx(
        &mut self,
        x: i16,
        y: i16,
        w: u32,
        h: u32,
        stats: &Stats,
    ) -> Result<Vec<u8>, String> {
        let row_bytes = (w as usize)
            .checked_mul(4)
            .ok_or_else(|| "row byte size overflow".to_string())?;
        let len = row_bytes
            .checked_mul(h as usize)
            .ok_or_else(|| "image byte size overflow".to_string())?;
        if len as u64 > MAX_SNAPSHOT_BYTES {
            return Err("snapshot exceeds MAX_SNAPSHOT_BYTES".into());
        }

        if self.shm_ok
            && w <= u16::MAX as u32
            && h <= u16::MAX as u32
            && let Some(bytes) = self.try_read_shm(x, y, w as u16, h as u16, len, stats)
        {
            return Ok(bytes);
        }

        self.read_core_strips(x, y, w, h, row_bytes, len, stats)
    }

    fn try_read_shm(
        &mut self,
        x: i16,
        y: i16,
        w: u16,
        h: u16,
        len: usize,
        stats: &Stats,
    ) -> Option<Vec<u8>> {
        if len > SHM_CACHE_MAX_BYTES {
            let seg = match ShmSeg::create(&self.conn, len) {
                Ok(s) => s,
                Err(_) => return None,
            };
            let reply = shm::get_image(
                &self.conn,
                self.root,
                x,
                y,
                w,
                h,
                !0,
                ImageFormat::Z_PIXMAP.into(),
                seg.seg,
                0,
            )
            .ok()
            .and_then(|c| c.reply().ok());
            let out = match reply {
                Some(r) if r.size as usize >= len => {
                    stats.shm_frames.fetch_add(1, Ordering::Relaxed);
                    Some(seg.bytes(len).to_vec())
                }
                _ => None,
            };
            seg.detach(&self.conn);
            let _ = self.conn.flush();
            return out;
        }

        if self.shm.as_ref().is_none_or(|s| s.cap < len) {
            if let Some(old) = self.shm.take() {
                old.detach(&self.conn);
            }
            match ShmSeg::create(&self.conn, len.max(64 * 1024)) {
                Ok(s) => self.shm = Some(s),
                Err(_) => {
                    self.shm_ok = false;
                    return None;
                }
            }
        }
        let seg = self.shm.as_ref()?;
        let reply = shm::get_image(
            &self.conn,
            self.root,
            x,
            y,
            w,
            h,
            !0,
            ImageFormat::Z_PIXMAP.into(),
            seg.seg,
            0,
        )
        .ok()
        .and_then(|c| c.reply().ok());
        match reply {
            Some(r) if r.size as usize >= len => {
                stats.shm_frames.fetch_add(1, Ordering::Relaxed);
                Some(seg.bytes(len).to_vec())
            }
            Some(_) => None,
            None => {
                self.shm_ok = false;
                None
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn read_core_strips(
        &self,
        x: i16,
        y: i16,
        w: u32,
        h: u32,
        row_bytes: usize,
        len: usize,
        stats: &Stats,
    ) -> Result<Vec<u8>, String> {
        let w16 = u16::try_from(w).map_err(|_| "width exceeds X11 u16 limit".to_string())?;
        let rows_per_strip = (CORE_STRIP_MAX_BYTES / row_bytes.max(1)).clamp(1, u16::MAX as usize);
        let mut out = Vec::with_capacity(len);
        let mut done_rows = 0usize;
        let total_rows = h as usize;
        while done_rows < total_rows {
            let chunk_rows = (total_rows - done_rows).min(rows_per_strip);
            let sy = i16::try_from(i32::from(y) + done_rows as i32)
                .map_err(|_| "strip y coordinate overflow".to_string())?;
            let reply = xproto::get_image(
                &self.conn,
                ImageFormat::Z_PIXMAP,
                self.root,
                x,
                sy,
                w16,
                chunk_rows as u16,
                !0,
            )
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| e.to_string())?;
            let expected = chunk_rows * row_bytes;
            if reply.data.len() < expected {
                return Err(format!(
                    "short X11 GetImage reply: got {} bytes, expected {expected}",
                    reply.data.len()
                ));
            }
            out.extend_from_slice(&reply.data[..expected]);
            done_rows += chunk_rows;
        }
        stats.core_frames.fetch_add(1, Ordering::Relaxed);
        Ok(out)
    }
}

impl Drop for DisplayConn {
    fn drop(&mut self) {
        if let Some(seg) = self.shm.take() {
            seg.detach(&self.conn);
            let _ = self.conn.flush();
        }
    }
}

pub struct X11DisplayProvider {
    display: String,
    use_shm: bool,
    stats: Arc<Stats>,
    conn: Mutex<Option<DisplayConn>>,
}

impl X11DisplayProvider {
    /// Verify the session is plain X11 (explicitly refusing Wayland/XWayland) and verify the
    /// root pixel format. `Err` carries a typed [`Refusal`].
    pub fn connect(opts: X11DisplayOptions) -> Result<Self, Refusal> {
        let display = match &opts.display {
            Some(d) => d.clone(),
            None => std::env::var("DISPLAY")
                .ok()
                .filter(|d| !d.is_empty())
                .ok_or(Refusal::NoDisplay)?,
        };
        session::admit_plain_x11(&display, false, true)?;
        Ok(Self {
            display,
            use_shm: opts.use_shm,
            stats: Arc::new(Stats::default()),
            conn: Mutex::new(None),
        })
    }

    pub fn stats(&self) -> Arc<Stats> {
        self.stats.clone()
    }

    pub fn display(&self) -> &str {
        &self.display
    }

    fn with_conn<R>(
        &self,
        stage: &'static str,
        f: impl FnOnce(&mut DisplayConn) -> Result<R, RpcError>,
    ) -> Result<R, RpcError> {
        let mut guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        if guard.as_ref().is_none_or(|c| !c.alive()) {
            *guard = Some(DisplayConn::open(&self.display, self.use_shm).map_err(|e| {
                RpcError::new(
                    ErrorCode::Unsupported,
                    stage,
                    format!("X11 display connection failed: {e}"),
                )
                .reason("backendUnavailable")
            })?);
        }
        let dc = guard.as_mut().expect("just connected");
        f(dc)
    }

    fn read_region_bgrx(
        &self,
        stage: &'static str,
        display: &DisplayInfo,
        region: Region,
    ) -> Result<Vec<u8>, RpcError> {
        self.with_conn(stage, |dc| {
            let (root_w, root_h) = dc.root_size().map_err(|e| {
                RpcError::new(
                    ErrorCode::Internal,
                    stage,
                    format!("cannot query X11 root geometry: {e}"),
                )
                .reason("backendUnavailable")
            })?;
            let origin_x = display.frame[0].round() as i64;
            let origin_y = display.frame[1].round() as i64;
            let rx = origin_x + i64::from(region.x);
            let ry = origin_y + i64::from(region.y);
            if rx < 0
                || ry < 0
                || rx + i64::from(region.w) > i64::from(root_w)
                || ry + i64::from(region.h) > i64::from(root_h)
            {
                return Err(RpcError::new(
                    ErrorCode::StaleTarget,
                    stage,
                    "display geometry changed; call display.list again",
                )
                .reason("staleTarget")
                .next("display.list"));
            }
            let x16 = i16::try_from(rx).map_err(|_| {
                RpcError::new(
                    ErrorCode::BadRequest,
                    stage,
                    "region x exceeds X11 coordinates",
                )
                .reason("regionOutsideDisplay")
            })?;
            let y16 = i16::try_from(ry).map_err(|_| {
                RpcError::new(
                    ErrorCode::BadRequest,
                    stage,
                    "region y exceeds X11 coordinates",
                )
                .reason("regionOutsideDisplay")
            })?;
            dc.read_root_bgrx(x16, y16, region.w, region.h, &self.stats)
                .map_err(|e| {
                    RpcError::new(
                        ErrorCode::Internal,
                        stage,
                        format!("X11 display capture failed: {e}"),
                    )
                    .reason("backendUnavailable")
                })
        })
    }
}

/// Enumerate active X11 displays: RandR 1.5 `GetMonitors` -> active CRTCs -> root screen fallback.
pub(crate) fn enumerate_displays(conn: &RustConnection, screen: usize) -> Vec<DisplayInfo> {
    let Some(root_screen) = conn.setup().roots.get(screen) else {
        return Vec::new();
    };
    let root = root_screen.root;
    let has_randr = conn
        .extension_information(randr::X11_EXTENSION_NAME)
        .ok()
        .flatten()
        .is_some();

    let mut out = if has_randr {
        enumerate_randr_monitors(conn, root)
            .filter(|v| !v.is_empty())
            .or_else(|| enumerate_randr_crtcs(conn, root).filter(|v| !v.is_empty()))
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    if out.is_empty() {
        let (w, h) = conn
            .get_geometry(root)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|g| (u32::from(g.width), u32::from(g.height)))
            .unwrap_or((
                u32::from(root_screen.width_in_pixels),
                u32::from(root_screen.height_in_pixels),
            ));
        if w > 0 && h > 0 {
            out.push(DisplayInfo {
                id: root.to_string(),
                frame: [0.0, 0.0, f64::from(w), f64::from(h)],
                pixel_size: [w, h],
                scale: 1.0,
                primary: true,
            });
        }
    }

    if !out.is_empty() && !out.iter().any(|d| d.primary) {
        out[0].primary = true;
    }
    out
}

fn enumerate_randr_monitors(conn: &RustConnection, root: Window) -> Option<Vec<DisplayInfo>> {
    let reply = conn.randr_get_monitors(root, true).ok()?.reply().ok()?;
    let mut out = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();
    for (idx, m) in reply.monitors.into_iter().enumerate() {
        if m.width == 0 || m.height == 0 {
            continue;
        }
        // Use opaque numeric XID (first output or synthetic index) — never expose hardware/EDID names.
        let mut id = m
            .outputs
            .first()
            .map(|o| o.to_string())
            .unwrap_or_else(|| format!("monitor-{}", idx + 1));
        if !seen_ids.insert(id.clone()) {
            id = format!("monitor-{}", idx + 1);
            seen_ids.insert(id.clone());
        }
        out.push(DisplayInfo {
            id,
            frame: [
                f64::from(m.x),
                f64::from(m.y),
                f64::from(m.width),
                f64::from(m.height),
            ],
            pixel_size: [u32::from(m.width), u32::from(m.height)],
            scale: 1.0,
            primary: m.primary,
        });
    }
    Some(out)
}

fn enumerate_randr_crtcs(conn: &RustConnection, root: Window) -> Option<Vec<DisplayInfo>> {
    let res = conn
        .randr_get_screen_resources_current(root)
        .ok()?
        .reply()
        .ok()?;
    let primary_out = conn
        .randr_get_output_primary(root)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| r.output)
        .filter(|&o| o != 0);
    let mut out = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();
    for crtc in res.crtcs {
        let Ok(cookie) = conn.randr_get_crtc_info(crtc, res.config_timestamp) else {
            continue;
        };
        let Ok(info) = cookie.reply() else {
            continue;
        };
        if info.width == 0 || info.height == 0 {
            continue;
        }
        let primary = primary_out.is_some_and(|po| info.outputs.contains(&po));
        let mut id = info.outputs.first().copied().unwrap_or(crtc).to_string();
        if !seen_ids.insert(id.clone()) {
            id = format!("crtc-{crtc}");
            seen_ids.insert(id.clone());
        }
        out.push(DisplayInfo {
            id,
            frame: [
                f64::from(info.x),
                f64::from(info.y),
                f64::from(info.width),
                f64::from(info.height),
            ],
            pixel_size: [u32::from(info.width), u32::from(info.height)],
            scale: 1.0,
            primary,
        });
    }
    Some(out)
}

fn monotonic_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid stack-allocated `timespec` pointer.
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    if rc == 0 && ts.tv_sec >= 0 && ts.tv_nsec >= 0 {
        (ts.tv_sec as u64)
            .saturating_mul(1_000_000_000)
            .saturating_add(ts.tv_nsec as u64)
    } else {
        0
    }
}

impl DisplayProvider for X11DisplayProvider {
    fn name(&self) -> &'static str {
        "x11"
    }

    fn is_simulated(&self) -> bool {
        false
    }

    fn screen_recording(&self) -> Option<bool> {
        Some(
            self.with_conn("display", |dc| Ok(dc.alive()))
                .unwrap_or(false),
        )
    }

    fn displays(&self) -> Result<Vec<DisplayInfo>, RpcError> {
        self.with_conn("display.list", |dc| {
            Ok(enumerate_displays(&dc.conn, dc.screen))
        })
    }

    fn capture(
        &self,
        display: &DisplayInfo,
        region: Region,
        format: Format,
        max_bytes: u64,
    ) -> Result<Shot, RpcError> {
        const M: &str = "display.capture";
        let bgrx = self.read_region_bgrx(M, display, region)?;
        let (w, h) = (region.w as usize, region.h as usize);
        let rgb = encode::bgrx_to_rgb(&bgrx, w, h, w * 4);
        let bytes = match format {
            Format::Png => {
                let fast = encode::encode_png_with_compression(&rgb, w, h, png::Compression::Fast)
                    .map_err(|e| {
                        RpcError::new(ErrorCode::Internal, M, format!("png encode failed: {e}"))
                            .reason("backendUnavailable")
                    })?;
                if (fast.len() as u64) <= max_bytes {
                    fast
                } else {
                    encode::encode_png_with_compression(&rgb, w, h, png::Compression::High)
                        .map_err(|e| {
                            RpcError::new(ErrorCode::Internal, M, format!("png encode failed: {e}"))
                                .reason("backendUnavailable")
                        })?
                }
            }
            Format::Jpeg => {
                let mut best = None;
                for q in [85u8, 70, 50, 35] {
                    let encoded = encode::encode_jpeg(&rgb, w, h, q).map_err(|e| {
                        RpcError::new(ErrorCode::Internal, M, format!("jpeg encode failed: {e}"))
                            .reason("backendUnavailable")
                    })?;
                    if (encoded.len() as u64) <= max_bytes {
                        best = Some(encoded);
                        break;
                    }
                    best = Some(encoded);
                }
                best.expect("quality list non-empty")
            }
        };
        if (bytes.len() as u64) > max_bytes {
            return Err(RpcError::new(
                ErrorCode::ResourceLimit,
                M,
                "image is larger than maxBytes; ask for a smaller region or jpeg",
            )
            .reason("maxBytesExceeded")
            .next("display.capture"));
        }
        Ok(Shot {
            bytes,
            width: region.w,
            height: region.h,
            format,
        })
    }

    fn snapshot(
        &self,
        display: &DisplayInfo,
        region: Region,
        encoding: SnapshotEncoding,
    ) -> Result<SnapshotBuffer, RpcError> {
        const M: &str = "display.snapshot";
        let mut bgrx = self.read_region_bgrx(M, display, region)?;
        let captured_at_monotonic_ns = monotonic_ns();
        let (w, h) = (region.w as usize, region.h as usize);
        let bytes: Arc<[u8]> = match encoding {
            SnapshotEncoding::Bgra8Premul => {
                // X11 root ZPixmap is 32-bit BGRX with undefined alpha byte; force opaque 0xFF.
                for px in bgrx.as_chunks_mut::<4>().0 {
                    px[3] = 0xFF;
                }
                Arc::from(bgrx.into_boxed_slice())
            }
            SnapshotEncoding::Png => {
                let rgb = encode::bgrx_to_rgb(&bgrx, w, h, w * 4);
                let png = encode::encode_png(&rgb, w, h).map_err(|e| {
                    RpcError::new(ErrorCode::Internal, M, format!("png encode failed: {e}"))
                        .reason("backendUnavailable")
                })?;
                if (png.len() as u64) > MAX_SNAPSHOT_BYTES {
                    return Err(RpcError::new(
                        ErrorCode::ResourceLimit,
                        M,
                        "snapshot exceeds maxBytes ceiling",
                    )
                    .reason("maxBytesExceeded")
                    .retryable());
                }
                Arc::from(png.into_boxed_slice())
            }
        };
        Ok(SnapshotBuffer {
            width: region.w,
            height: region.h,
            stride: region.w.saturating_mul(4),
            encoding,
            color_space: "sRGB".into(),
            captured_at_monotonic_ns,
            bytes,
        })
    }
}
