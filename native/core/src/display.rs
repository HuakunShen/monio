//! Group `display` (cargo feature `display`, capability `screen.display.read`): one-shot screenshot of a whole
//! display or a region of it. Distinct from `screen.read` (frames of an approved WINDOW). Never persists: the image
//! is returned to the caller and never written by the host.
//!
//! COORDINATE CONVENTION (pinned by tests): a `region` is `{x, y, w, h}` in whole PIXELS of the captured display
//! bitmap, local to that display, origin at the TOP-LEFT of the display, y growing downward. It does not depend on
//! the display's position in the global desktop (a secondary display at a negative global origin uses (0,0) for its
//! own top-left) and it is NOT in points: a 2x Retina display of 1440x900 points has 2880x1800 pixels, and its pixel
//! region is NOT scaled by the host. `display.list` reports both (`frame` in global points, `pixelSize`, `scale`).
//! A region that does not lie fully inside the display is refused (`badRequest` + reason `regionOutsideDisplay`); it
//! is never clamped, so a caller can not mistake a cut-off image for the area it asked about.
use crate::error::{ErrorCode, RpcError};
use serde_json::Value;
use std::sync::Arc;

pub const CAPABILITY: &str = "screen.display.read";
/// Largest edge of a region, and largest region area (an 8K display is 33 M pixels).
pub const MAX_REGION_DIM: u64 = 32_768;
pub const MAX_REGION_PIXELS: u64 = 64 * 1024 * 1024;
/// The image travels inline (base64) in one control frame (256 KiB); this is the largest image that fits.
pub const INLINE_MAX_BYTES: u64 = 180_000;
/// Single high-resolution snapshot payload limit (160 MiB; fits uncompressed 8K BGRA8).
pub const MAX_SNAPSHOT_BYTES: u64 = 160 * 1024 * 1024;
/// Host-wide staged snapshot byte budget across all active sessions (320 MiB).
pub const HOST_SNAPSHOT_BUDGET_BYTES: u64 = 320 * 1024 * 1024;
/// Maximum unclaimed snapshots held concurrently per session.
pub const MAX_UNCLAIMED_SNAPSHOTS_PER_SESSION: usize = 2;
/// Default ticket attachment deadline for staged snapshots.
pub const SNAPSHOT_ATTACH_WITHIN_MS: u64 = 5_000;
/// Maximum binary chunk size streamed per snapshot packet (1 MiB).
pub const SNAPSHOT_CHUNK_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct DisplayInfo {
    /// Native display id as a string (macOS CGDirectDisplayID). Carries no name: a display name can identify the
    /// owner's equipment or content.
    pub id: String,
    /// x, y, width, height in GLOBAL points, top-left origin (a display left of the primary has a negative x).
    pub frame: [f64; 4],
    /// Size of the display's bitmap in pixels.
    pub pixel_size: [u32; 2],
    pub scale: f64,
    pub primary: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Png,
    Jpeg,
}

impl Format {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "png" => Some(Self::Png),
            "jpeg" => Some(Self::Jpeg),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
        }
    }
    pub fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Shot {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub format: Format,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotEncoding {
    Png,
    Bgra8Premul,
}

impl SnapshotEncoding {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "png" => Some(Self::Png),
            "bgra8-premul" => Some(Self::Bgra8Premul),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Bgra8Premul => "bgra8-premul",
        }
    }
    pub fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Bgra8Premul => "application/x-monio-bgra8-premul",
        }
    }
}

#[derive(Debug, Clone)]
pub struct SnapshotBuffer {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub encoding: SnapshotEncoding,
    pub color_space: String,
    pub captured_at_monotonic_ns: u64,
    pub bytes: Arc<[u8]>,
}

pub trait DisplayProvider: Send + Sync {
    fn name(&self) -> &'static str;
    fn is_simulated(&self) -> bool;
    /// Never prompts for a permission.
    fn displays(&self) -> Result<Vec<DisplayInfo>, RpcError>;
    /// `region` is already validated against `display` by the host (see [`resolve_region`]). A missing Screen
    /// Recording grant is `consentNeeded`; a provider never asks for it.
    fn capture(
        &self,
        display: &DisplayInfo,
        region: Region,
        format: Format,
        max_bytes: u64,
    ) -> Result<Shot, RpcError>;
    /// Full-resolution snapshot suitable for two-stage binary transport. Defaults to encoding `Png` via `capture`
    /// unless overridden by a binary-capable provider.
    fn snapshot(
        &self,
        display: &DisplayInfo,
        region: Region,
        encoding: SnapshotEncoding,
    ) -> Result<SnapshotBuffer, RpcError> {
        if encoding != SnapshotEncoding::Png {
            return Err(RpcError::new(
                ErrorCode::Unsupported,
                "display.snapshot",
                "provider does not support raw bgra8-premul snapshot encoding",
            )
            .reason("formatUnsupported"));
        }
        let shot = self.capture(display, region, Format::Png, MAX_SNAPSHOT_BYTES)?;
        Ok(SnapshotBuffer {
            width: shot.width,
            height: shot.height,
            stride: shot.width.saturating_mul(4),
            encoding,
            color_space: "sRGB".into(),
            captured_at_monotonic_ns: 0,
            bytes: Arc::from(shot.bytes.into_boxed_slice()),
        })
    }
    /// Whether Screen Recording is granted (read-only), when the provider can tell.
    fn screen_recording(&self) -> Option<bool> {
        None
    }
}

/// Parse the optional `region` parameter. Negative origin: outside; zero or negative size: empty; a fractional or
/// non-numeric value: `badRegion`. Sizes beyond u32 saturate (they are refused as too large afterwards).
pub fn parse_region(v: Option<&Value>) -> Result<Option<(i64, i64, i64, i64)>, RpcError> {
    let Some(v) = v.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let bad = || {
        RpcError::new(
            ErrorCode::BadRequest,
            "display.capture",
            "region must be {x,y,w,h} whole pixels",
        )
        .reason("badRegion")
    };
    let get = |k: &str| -> Result<i64, RpcError> {
        let n = v.get(k).ok_or_else(bad)?;
        n.as_i64()
            .or_else(|| n.as_u64().map(|u| u.min(i64::MAX as u64) as i64))
            .ok_or_else(bad)
    };
    Ok(Some((get("x")?, get("y")?, get("w")?, get("h")?)))
}

/// THE region bounds check: the region must be non-empty, not oversized and lie fully inside the display bitmap.
/// `None` means the whole display. (Removing the bounds part makes `regionOutsideDisplay` tests fail: negative control.)
pub fn resolve_region(
    d: &DisplayInfo,
    region: Option<(i64, i64, i64, i64)>,
) -> Result<Region, RpcError> {
    let [pw, ph] = d.pixel_size;
    let Some((x, y, w, h)) = region else {
        return Ok(Region {
            x: 0,
            y: 0,
            w: pw,
            h: ph,
        });
    };
    let refuse = |code, msg: &str, reason: &str| {
        Err(RpcError::new(code, "display.capture", msg).reason(reason))
    };
    if w <= 0 || h <= 0 {
        return refuse(ErrorCode::BadRequest, "region is empty", "emptyRegion");
    }
    if w as u64 > MAX_REGION_DIM
        || h as u64 > MAX_REGION_DIM
        || (w as u64).saturating_mul(h as u64) > MAX_REGION_PIXELS
    {
        return refuse(
            ErrorCode::ResourceLimit,
            "region is larger than the host allows",
            "regionTooLarge",
        );
    }
    if x < 0 || y < 0 || x as u64 + w as u64 > pw as u64 || y as u64 + h as u64 > ph as u64 {
        return refuse(
            ErrorCode::BadRequest,
            "region is not fully inside the display",
            "regionOutsideDisplay",
        );
    }
    Ok(Region {
        x: x as u32,
        y: y as u32,
        w: w as u32,
        h: h as u32,
    })
}

// ---- SIMULATED provider ------------------------------------------------------------------------------------------

/// Colour of pixel (x, y) of display `tag` in the synthetic pattern, in DISPLAY-LOCAL pixel coordinates:
/// red = x mod 256, green = y mod 256, blue = the display's tag. A test can therefore tell which pixel it got.
pub fn synthetic_pixel(tag: u8, x: u32, y: u32) -> [u8; 3] {
    [(x & 255) as u8, (y & 255) as u8, tag]
}

/// SIMULATED displays: `1` primary 1440x900 points at scale 2 (2880x1800 pixels), `2` secondary 1920x1080 at scale 1
/// to the LEFT of the primary (negative global x), `3` a small 160x100 display (whole-display screenshots fit inline).
pub struct SyntheticDisplays;

impl SyntheticDisplays {
    pub fn lab() -> Self {
        Self
    }
    fn tag(id: &str) -> u8 {
        match id {
            "1" => 0x40,
            "2" => 0x80,
            _ => 0xC0,
        }
    }
}

impl DisplayProvider for SyntheticDisplays {
    fn name(&self) -> &'static str {
        "synthetic"
    }
    fn is_simulated(&self) -> bool {
        true
    }
    fn displays(&self) -> Result<Vec<DisplayInfo>, RpcError> {
        let d = |id: &str, f: [f64; 4], px: [u32; 2], scale: f64, primary| DisplayInfo {
            id: id.into(),
            frame: f,
            pixel_size: px,
            scale,
            primary,
        };
        Ok(vec![
            d("1", [0.0, 0.0, 1440.0, 900.0], [2880, 1800], 2.0, true),
            d(
                "2",
                [-1920.0, 0.0, 1920.0, 1080.0],
                [1920, 1080],
                1.0,
                false,
            ),
            d("3", [1440.0, 0.0, 160.0, 100.0], [160, 100], 1.0, false),
        ])
    }
    fn capture(
        &self,
        display: &DisplayInfo,
        r: Region,
        format: Format,
        _max_bytes: u64,
    ) -> Result<Shot, RpcError> {
        // The synthetic provider has no JPEG encoder: say so instead of returning a PNG under a JPEG name.
        if format == Format::Jpeg {
            return Err(RpcError::new(
                ErrorCode::Unsupported,
                "display.capture",
                "the synthetic provider only produces png",
            )
            .reason("formatUnsupported"));
        }
        let tag = Self::tag(&display.id);
        let mut rgb = Vec::with_capacity(r.w as usize * r.h as usize * 3);
        for row in 0..r.h {
            for col in 0..r.w {
                rgb.extend_from_slice(&synthetic_pixel(tag, r.x + col, r.y + row));
            }
        }
        Ok(Shot {
            bytes: png_rgb_stored(r.w, r.h, &rgb),
            width: r.w,
            height: r.h,
            format,
        })
    }
    fn snapshot(
        &self,
        display: &DisplayInfo,
        r: Region,
        encoding: SnapshotEncoding,
    ) -> Result<SnapshotBuffer, RpcError> {
        let tag = Self::tag(&display.id);
        let bytes: Arc<[u8]> = match encoding {
            SnapshotEncoding::Png => {
                let mut rgb = Vec::with_capacity(r.w as usize * r.h as usize * 3);
                for row in 0..r.h {
                    for col in 0..r.w {
                        rgb.extend_from_slice(&synthetic_pixel(tag, r.x + col, r.y + row));
                    }
                }
                Arc::from(png_rgb_stored(r.w, r.h, &rgb).into_boxed_slice())
            }
            SnapshotEncoding::Bgra8Premul => {
                let mut bgra = Vec::with_capacity(r.w as usize * r.h as usize * 4);
                for row in 0..r.h {
                    for col in 0..r.w {
                        let [red, green, blue] = synthetic_pixel(tag, r.x + col, r.y + row);
                        bgra.extend_from_slice(&[blue, green, red, 255]);
                    }
                }
                Arc::from(bgra.into_boxed_slice())
            }
        };
        Ok(SnapshotBuffer {
            width: r.w,
            height: r.h,
            stride: r.w.saturating_mul(4),
            encoding,
            color_space: "sRGB".into(),
            captured_at_monotonic_ns: 1,
            bytes,
        })
    }
}

// ---- minimal PNG (stored deflate: valid PNG, no compression) ------------------------------------------------------

fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
    }
    !c
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &x in data {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    let mut c = kind.to_vec();
    c.extend_from_slice(body);
    out.extend_from_slice(&c);
    out.extend_from_slice(&crc32(&c).to_be_bytes());
}

/// 8-bit RGB PNG whose IDAT is a zlib stream of stored blocks.
pub fn png_rgb_stored(w: u32, h: u32, rgb: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity(rgb.len() + h as usize);
    for row in rgb.chunks(w as usize * 3) {
        raw.push(0); // filter: none
        raw.extend_from_slice(row);
    }
    let mut z = vec![0x78, 0x01];
    let mut blocks = raw.chunks(65_535).peekable();
    if blocks.peek().is_none() {
        z.extend_from_slice(&[1, 0, 0, 0xFF, 0xFF]);
    }
    while let Some(b) = blocks.next() {
        z.push(u8::from(blocks.peek().is_none()));
        z.extend_from_slice(&(b.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(b.len() as u16)).to_le_bytes());
        z.extend_from_slice(b);
    }
    z.extend_from_slice(&adler32(&raw).to_be_bytes());
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

/// Decode a PNG written by [`png_rgb_stored`] (8-bit RGB, stored deflate): `(width, height, rgb)`. For tests and
/// the example's self-check only; it is not a general PNG decoder (compressed PNGs from a real helper are refused).
pub fn decode_stored_png(png: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if png.get(..8)? != [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return None;
    }
    let (mut pos, mut w, mut h, mut idat) = (8usize, 0u32, 0u32, Vec::new());
    while pos + 12 <= png.len() {
        let len = u32::from_be_bytes(png[pos..pos + 4].try_into().ok()?) as usize;
        let kind = &png[pos + 4..pos + 8];
        let body = png.get(pos + 8..pos + 8 + len)?;
        let crc = u32::from_be_bytes(png.get(pos + 8 + len..pos + 12 + len)?.try_into().ok()?);
        if crc != crc32(&png[pos + 4..pos + 8 + len]) {
            return None;
        }
        match kind {
            b"IHDR" => {
                w = u32::from_be_bytes(body.get(..4)?.try_into().ok()?);
                h = u32::from_be_bytes(body.get(4..8)?.try_into().ok()?);
                if body.get(8..10)? != [8, 2] {
                    return None;
                }
            }
            b"IDAT" => idat.extend_from_slice(body),
            _ => {}
        }
        pos += 12 + len;
    }
    let mut z = idat.get(2..idat.len().checked_sub(4)?)?;
    let mut raw = Vec::new();
    loop {
        let hdr = *z.first()?;
        let n = u16::from_le_bytes(z.get(1..3)?.try_into().ok()?) as usize;
        if hdr & 6 != 0 {
            return None; // not a stored block
        }
        raw.extend_from_slice(z.get(5..5 + n)?);
        z = &z[5 + n..];
        if hdr & 1 == 1 {
            break;
        }
    }
    let stride = w as usize * 3 + 1;
    if raw.len() != stride * h as usize {
        return None;
    }
    let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
    for row in raw.chunks(stride) {
        if row[0] != 0 {
            return None;
        }
        rgb.extend_from_slice(&row[1..]);
    }
    Some((w, h, rgb))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d1() -> DisplayInfo {
        SyntheticDisplays.displays().unwrap().remove(0)
    }

    #[test]
    fn png_round_trips_and_pattern_is_display_local() {
        let p = SyntheticDisplays;
        let d2 = p.displays().unwrap().remove(1);
        let r = Region {
            x: 5,
            y: 7,
            w: 4,
            h: 3,
        };
        let s = p.capture(&d2, r, Format::Png, 1 << 20).unwrap();
        let (w, h, rgb) = decode_stored_png(&s.bytes).unwrap();
        assert_eq!((w, h), (4, 3));
        assert_eq!(&rgb[0..3], &synthetic_pixel(0x80, 5, 7));
        assert_eq!(&rgb[rgb.len() - 3..], &synthetic_pixel(0x80, 8, 9));
    }

    #[test]
    fn region_convention_is_pixels_top_left_not_points() {
        // Display 1 is 1440x900 POINTS at scale 2: its pixel bounds are 2880x1800.
        let d = d1();
        assert!(resolve_region(&d, Some((2000, 1000, 800, 800))).is_ok());
        let full = resolve_region(&d, None).unwrap();
        assert_eq!((full.w, full.h), (2880, 1800));
        // One pixel past the right/bottom edge is outside; the last pixel is inside.
        assert!(resolve_region(&d, Some((2879, 1799, 1, 1))).is_ok());
        for r in [
            (2879, 0, 2, 1),
            (0, 1799, 1, 2),
            (-1, 0, 1, 1),
            (0, -1, 1, 1),
        ] {
            let e = resolve_region(&d, Some(r)).unwrap_err();
            assert_eq!(e.reason.as_deref(), Some("regionOutsideDisplay"), "{r:?}");
        }
    }

    #[test]
    fn region_refusals_are_typed() {
        let d = d1();
        let e = resolve_region(&d, Some((0, 0, 0, 5))).unwrap_err();
        assert_eq!(e.reason.as_deref(), Some("emptyRegion"));
        let e = resolve_region(&d, Some((0, 0, 40_000, 1))).unwrap_err();
        assert_eq!(
            (e.code, e.reason.as_deref()),
            (ErrorCode::ResourceLimit, Some("regionTooLarge"))
        );
        let e =
            parse_region(Some(&serde_json::json!({"x": 0.5, "y": 0, "w": 1, "h": 1}))).unwrap_err();
        assert_eq!(e.reason.as_deref(), Some("badRegion"));
        assert!(parse_region(Some(&serde_json::json!({"x": 0}))).is_err());
        assert_eq!(parse_region(None).unwrap(), None);
    }

    #[test]
    fn decoder_refuses_a_corrupt_png() {
        let mut p = png_rgb_stored(2, 2, &[7; 12]);
        assert!(decode_stored_png(&p).is_some());
        let n = p.len();
        p[n - 20] ^= 1;
        assert!(decode_stored_png(&p).is_none());
    }
}
