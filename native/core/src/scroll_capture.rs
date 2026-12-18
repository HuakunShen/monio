//! Group `scroll-capture` (PARITY G17): self-contained pure-Rust RGBA PNG encoding, vertical
//! overlap matching/stitching, limits, and a deterministic [`SyntheticScrollCapture`] provider.

use crate::error::{ErrorCode, RpcError};
use crate::protocol::b64;
use serde::{Deserialize, Serialize};

pub const DEFAULT_STEP_PX: u32 = 120;
pub const DEFAULT_MAX_STEPS: u32 = 20;
pub const MAX_STEPS_CEILING: u32 = 50;
pub const MAX_HEIGHT_PX_CEILING: u32 = 32_768;
pub const MAX_BYTES_CEILING: usize = 16 * 1024 * 1024;
pub const DEFAULT_STOP_ON_DUPLICATE: u32 = 2;

pub const SYNTHETIC_WIDTH: u32 = 160;
pub const SYNTHETIC_TOTAL_HEIGHT: u32 = 480;
pub const SYNTHETIC_VIEWPORT_HEIGHT: u32 = 160;

const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
const CHANNEL_TOLERANCE: u8 = 2;

/// Direction of scrolling during a scroll-capture run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum ScrollDirection {
    #[default]
    Down,
    Up,
}

impl ScrollDirection {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "down" => Some(Self::Down),
            "up" => Some(Self::Up),
            _ => None,
        }
    }
}

fn default_step_px() -> u32 {
    DEFAULT_STEP_PX
}
fn default_max_steps() -> u32 {
    DEFAULT_MAX_STEPS
}
fn default_max_height_px() -> u32 {
    MAX_HEIGHT_PX_CEILING
}
fn default_max_bytes() -> usize {
    MAX_BYTES_CEILING
}
fn default_stop_on_duplicate() -> u32 {
    DEFAULT_STOP_ON_DUPLICATE
}

/// Options governing a scrolling capture run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScrollCaptureOptions {
    pub target: String,
    #[serde(default)]
    pub direction: ScrollDirection,
    #[serde(default = "default_step_px")]
    pub step_px: u32,
    #[serde(default = "default_max_steps")]
    pub max_steps: u32,
    #[serde(default = "default_max_height_px")]
    pub max_height_px: u32,
    #[serde(default = "default_max_bytes")]
    pub max_bytes: usize,
    #[serde(default = "default_stop_on_duplicate")]
    pub stop_on_duplicate: u32,
}

impl Default for ScrollCaptureOptions {
    fn default() -> Self {
        Self {
            target: String::new(),
            direction: ScrollDirection::Down,
            step_px: DEFAULT_STEP_PX,
            max_steps: DEFAULT_MAX_STEPS,
            max_height_px: MAX_HEIGHT_PX_CEILING,
            max_bytes: MAX_BYTES_CEILING,
            stop_on_duplicate: DEFAULT_STOP_ON_DUPLICATE,
        }
    }
}

impl ScrollCaptureOptions {
    /// Enforce floors (`badParams`) and ceilings (`limitAboveCeiling`).
    pub fn validate(&self) -> Result<(), RpcError> {
        self.validate_at("scroll.capture")
    }

    /// Enforce floors and ceilings at an explicit RPC stage.
    pub fn validate_at(&self, stage: &str) -> Result<(), RpcError> {
        if self.target.trim().is_empty() {
            return Err(
                RpcError::new(ErrorCode::BadRequest, stage, "missing string `target`")
                    .reason("badParams"),
            );
        }
        if self.step_px == 0 {
            return Err(
                RpcError::new(ErrorCode::BadRequest, stage, "stepPx must be at least 1")
                    .reason("badParams"),
            );
        }
        if self.step_px > MAX_HEIGHT_PX_CEILING {
            return Err(RpcError::new(
                ErrorCode::ResourceLimit,
                stage,
                format!(
                    "stepPx ({}) exceeds ceiling of {MAX_HEIGHT_PX_CEILING}",
                    self.step_px
                ),
            )
            .reason("limitAboveCeiling"));
        }
        if self.max_steps == 0 {
            return Err(
                RpcError::new(ErrorCode::BadRequest, stage, "maxSteps must be at least 1")
                    .reason("badParams"),
            );
        }
        if self.max_steps > MAX_STEPS_CEILING {
            return Err(RpcError::new(
                ErrorCode::ResourceLimit,
                stage,
                format!(
                    "maxSteps ({}) exceeds ceiling of {MAX_STEPS_CEILING}",
                    self.max_steps
                ),
            )
            .reason("limitAboveCeiling"));
        }
        if self.max_height_px == 0 {
            return Err(RpcError::new(
                ErrorCode::BadRequest,
                stage,
                "maxHeightPx must be at least 1",
            )
            .reason("badParams"));
        }
        if self.max_height_px > MAX_HEIGHT_PX_CEILING {
            return Err(RpcError::new(
                ErrorCode::ResourceLimit,
                stage,
                format!(
                    "maxHeightPx ({}) exceeds ceiling of {MAX_HEIGHT_PX_CEILING}",
                    self.max_height_px
                ),
            )
            .reason("limitAboveCeiling"));
        }
        if self.max_bytes == 0 {
            return Err(
                RpcError::new(ErrorCode::BadRequest, stage, "maxBytes must be at least 1")
                    .reason("badParams"),
            );
        }
        if self.max_bytes > MAX_BYTES_CEILING {
            return Err(RpcError::new(
                ErrorCode::ResourceLimit,
                stage,
                format!(
                    "maxBytes ({}) exceeds ceiling of {MAX_BYTES_CEILING}",
                    self.max_bytes
                ),
            )
            .reason("limitAboveCeiling"));
        }
        if self.stop_on_duplicate == 0 {
            return Err(RpcError::new(
                ErrorCode::BadRequest,
                stage,
                "stopOnDuplicate must be at least 1",
            )
            .reason("badParams"));
        }
        Ok(())
    }
}

/// Output of a completed scrolling capture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScrollCaptureResult {
    pub width: u32,
    pub height: u32,
    pub steps_taken: u32,
    pub overlaps_px: Vec<u32>,
    pub stop_reason: String,
    pub format: String,
    pub data_b64: String,
    pub byte_len: usize,
    pub simulated: bool,
}

/// Backend provider capable of performing a scrolling capture.
pub trait ScrollCaptureProvider: Send + Sync {
    fn name(&self) -> &'static str {
        "scroll"
    }
    fn is_simulated(&self) -> bool {
        false
    }
    fn capture(&self, opts: &ScrollCaptureOptions) -> Result<ScrollCaptureResult, RpcError>;
}

// --------------------------------------------------------------------------- Pure-Rust stored RGBA PNG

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

fn push_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// Encode tightly-packed 8-bit RGBA pixels into an uncompressed (zlib stored-block) PNG.
pub fn encode_rgba_png(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    let row_bytes = (w as usize).saturating_mul(4);
    assert_eq!(
        rgba.len(),
        row_bytes.saturating_mul(h as usize),
        "RGBA byte slice must match width * height * 4"
    );

    let mut raw = Vec::with_capacity(rgba.len().saturating_add(h as usize));
    if row_bytes == 0 {
        raw.resize(h as usize, 0);
    } else {
        for row in rgba.chunks_exact(row_bytes) {
            raw.push(0); // filter type 0 (None)
            raw.extend_from_slice(row);
        }
    }

    let mut zlib = Vec::with_capacity(raw.len() + (raw.len() / 65_535 + 1) * 5 + 6);
    zlib.extend_from_slice(&[0x78, 0x01]);
    if raw.is_empty() {
        zlib.extend_from_slice(&[0x01, 0x00, 0x00, 0xFF, 0xFF]);
    } else {
        let mut blocks = raw.chunks(65_535).peekable();
        while let Some(block) = blocks.next() {
            zlib.push(u8::from(blocks.peek().is_none()));
            let len = block.len() as u16;
            zlib.extend_from_slice(&len.to_le_bytes());
            zlib.extend_from_slice(&(!len).to_le_bytes());
            zlib.extend_from_slice(block);
        }
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut out = Vec::with_capacity(PNG_SIG.len() + 25 + 12 + zlib.len() + 12);
    out.extend_from_slice(&PNG_SIG);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit depth, color type 6 = RGBA
    push_png_chunk(&mut out, b"IHDR", &ihdr);
    push_png_chunk(&mut out, b"IDAT", &zlib);
    push_png_chunk(&mut out, b"IEND", &[]);
    out
}

/// Decode a stored-block 8-bit RGBA PNG written by [`encode_rgba_png`].
pub fn decode_rgba_png(png: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if png.get(..8)? != PNG_SIG {
        return None;
    }
    let mut pos = 8usize;
    let mut w = 0u32;
    let mut h = 0u32;
    let mut saw_ihdr = false;
    let mut saw_iend = false;
    let mut idat = Vec::new();

    while pos + 12 <= png.len() {
        let len = u32::from_be_bytes(png[pos..pos + 4].try_into().ok()?) as usize;
        let kind = &png[pos + 4..pos + 8];
        let body_end = pos.checked_add(8)?.checked_add(len)?;
        let crc_end = body_end.checked_add(4)?;
        let body = png.get(pos + 8..body_end)?;
        let crc = u32::from_be_bytes(png.get(body_end..crc_end)?.try_into().ok()?);
        if crc != crc32(&png[pos + 4..body_end]) {
            return None;
        }
        match kind {
            b"IHDR" => {
                if body.len() != 13 {
                    return None;
                }
                w = u32::from_be_bytes(body[0..4].try_into().ok()?);
                h = u32::from_be_bytes(body[4..8].try_into().ok()?);
                if w == 0 || h == 0 || body[8..13] != [8, 6, 0, 0, 0] {
                    return None;
                }
                saw_ihdr = true;
            }
            b"IDAT" => idat.extend_from_slice(body),
            b"IEND" => {
                saw_iend = true;
                pos = crc_end;
                break;
            }
            _ => {}
        }
        pos = crc_end;
    }
    if !saw_ihdr || !saw_iend || pos != png.len() || idat.len() < 6 {
        return None;
    }

    let expected_adler = u32::from_be_bytes(idat[idat.len() - 4..].try_into().ok()?);
    let mut z = &idat[2..idat.len() - 4];
    let mut raw = Vec::new();
    loop {
        let hdr = *z.first()?;
        if hdr & 6 != 0 {
            return None; // only stored deflate blocks are supported
        }
        let n = u16::from_le_bytes(z.get(1..3)?.try_into().ok()?) as usize;
        let nlen = u16::from_le_bytes(z.get(3..5)?.try_into().ok()?);
        if (n as u16) != !nlen {
            return None;
        }
        let block_end = 5usize.checked_add(n)?;
        raw.extend_from_slice(z.get(5..block_end)?);
        z = &z[block_end..];
        if hdr & 1 == 1 {
            break;
        }
    }
    if !z.is_empty() || adler32(&raw) != expected_adler {
        return None;
    }

    let row_bytes = (w as usize).checked_mul(4)?;
    let stride = row_bytes.checked_add(1)?;
    if raw.len() != stride.checked_mul(h as usize)? {
        return None;
    }
    let mut rgba = Vec::with_capacity(row_bytes.checked_mul(h as usize)?);
    for row in raw.chunks_exact(stride) {
        if row[0] != 0 {
            return None;
        }
        rgba.extend_from_slice(&row[1..]);
    }
    Some((w, h, rgba))
}

// --------------------------------------------------------------------------- Vertical overlap & stitching

/// Find the vertical pixel overlap between the bottom of `top_rgba` and the top of `bottom_rgba`.
///
/// Searches largest-to-smallest overlap in `[min_overlap.max(1), max_overlap]`, preferring exact
/// byte matches before falling back to small per-channel tolerance matching.
pub fn find_vertical_overlap(
    top_rgba: &[u8],
    bottom_rgba: &[u8],
    width: u32,
    min_overlap: u32,
    max_overlap: u32,
) -> Option<u32> {
    let row_bytes = (width as usize).checked_mul(4)?;
    if row_bytes == 0
        || !top_rgba.len().is_multiple_of(row_bytes)
        || !bottom_rgba.len().is_multiple_of(row_bytes)
    {
        return None;
    }
    let h_top = top_rgba.len() / row_bytes;
    let h_bot = bottom_rgba.len() / row_bytes;
    let upper = (max_overlap as usize).min(h_top).min(h_bot);
    let lower = (min_overlap as usize).max(1);
    if lower > upper {
        return None;
    }

    // Pass 1: exact row-band match.
    for k in (lower..=upper).rev() {
        let len = k * row_bytes;
        let top_tail = &top_rgba[(h_top - k) * row_bytes..];
        let bot_head = &bottom_rgba[..len];
        if top_tail == bot_head {
            return Some(k as u32);
        }
    }

    // Pass 2: tolerance row-band match.
    for k in (lower..=upper).rev() {
        let len = k * row_bytes;
        let top_tail = &top_rgba[(h_top - k) * row_bytes..];
        let bot_head = &bottom_rgba[..len];
        if top_tail
            .iter()
            .zip(bot_head.iter())
            .all(|(&a, &b)| a.abs_diff(b) <= CHANNEL_TOLERANCE)
        {
            return Some(k as u32);
        }
    }

    None
}

/// Stitch a top-to-bottom sequence of `(width, height, rgba)` frames into a single tall RGBA image.
///
/// Returns `(width, total_height, rgba_bytes, overlaps_px)`.
pub fn stitch_vertical_rgba(
    frames: &[(u32, u32, Vec<u8>)],
    min_overlap: u32,
    max_height_px: u32,
) -> Result<(u32, u32, Vec<u8>, Vec<u32>), RpcError> {
    const STAGE: &str = "scroll.capture";
    let Some((width, first_h, first_bytes)) = frames.first() else {
        return Err(
            RpcError::new(ErrorCode::BadRequest, STAGE, "no frames to stitch").reason("badParams"),
        );
    };
    let width = *width;
    if width == 0 || *first_h == 0 {
        return Err(RpcError::new(
            ErrorCode::BadRequest,
            STAGE,
            "frame dimensions must be positive",
        )
        .reason("badParams"));
    }
    if max_height_px == 0 {
        return Err(
            RpcError::new(ErrorCode::BadRequest, STAGE, "maxHeightPx must be positive")
                .reason("badParams"),
        );
    }
    let row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or_else(|| RpcError::new(ErrorCode::ResourceLimit, STAGE, "width overflow"))?;

    for (w, h, bytes) in frames {
        if *w != width || *h == 0 {
            return Err(RpcError::new(
                ErrorCode::BadRequest,
                STAGE,
                "all frames must share a positive width and non-zero height",
            )
            .reason("badParams"));
        }
        let expected = (*h as usize).checked_mul(row_bytes);
        if expected != Some(bytes.len()) {
            return Err(RpcError::new(
                ErrorCode::BadRequest,
                STAGE,
                "frame buffer length does not match RGBA dimensions",
            )
            .reason("badParams"));
        }
    }

    if *first_h > max_height_px {
        return Err(RpcError::new(
            ErrorCode::ResourceLimit,
            STAGE,
            format!("frame height ({first_h}) exceeds maxHeightPx ({max_height_px})"),
        )
        .reason("limitAboveCeiling"));
    }

    let mut out = first_bytes.clone();
    let mut total_h = *first_h;
    let mut overlaps = Vec::with_capacity(frames.len().saturating_sub(1));

    for pair in frames.windows(2) {
        let prev = &pair[0];
        let curr = &pair[1];
        let max_overlap = prev.1.min(curr.1);
        let overlap =
            find_vertical_overlap(&prev.2, &curr.2, width, min_overlap, max_overlap).unwrap_or(0);
        let add_rows = curr.1 - overlap;
        let next_h = total_h.checked_add(add_rows).ok_or_else(|| {
            RpcError::new(ErrorCode::ResourceLimit, STAGE, "height overflow")
                .reason("limitAboveCeiling")
        })?;
        if next_h > max_height_px {
            return Err(RpcError::new(
                ErrorCode::ResourceLimit,
                STAGE,
                format!("stitched height ({next_h}) exceeds maxHeightPx ({max_height_px})"),
            )
            .reason("limitAboveCeiling"));
        }
        overlaps.push(overlap);
        let start_byte = (overlap as usize) * row_bytes;
        out.extend_from_slice(&curr.2[start_byte..]);
        total_h = next_h;
    }

    Ok((width, total_h, out, overlaps))
}

// --------------------------------------------------------------------------- SyntheticScrollCapture

/// Deterministic SIMULATED scroll-capture provider over a tall `160x480` striped RGBA document.
#[derive(Debug, Clone)]
pub struct SyntheticScrollCapture {
    pub width: u32,
    pub total_height: u32,
    pub viewport_height: u32,
}

impl Default for SyntheticScrollCapture {
    fn default() -> Self {
        Self {
            width: SYNTHETIC_WIDTH,
            total_height: SYNTHETIC_TOTAL_HEIGHT,
            viewport_height: SYNTHETIC_VIEWPORT_HEIGHT,
        }
    }
}

impl SyntheticScrollCapture {
    pub fn new() -> Self {
        Self::default()
    }

    /// Construct a synthetic scroll document with explicit dimensions (must be positive).
    pub fn with_dimensions(width: u32, total_height: u32, viewport_height: u32) -> Self {
        Self {
            width: width.max(1),
            total_height: total_height.max(1),
            viewport_height: viewport_height.max(1),
        }
    }

    /// Generate the full deterministic RGBA document with unique colored horizontal stripes and row tags.
    pub fn document_rgba(&self) -> (u32, u32, Vec<u8>) {
        let w = self.width;
        let h = self.total_height;
        let mut rgba = Vec::with_capacity(w as usize * h as usize * 4);
        for y in 0..h {
            let stripe = (y / 16) as u8;
            let row_lo = (y & 0xFF) as u8;
            let row_hi = ((y >> 8) & 0xFF) as u8;
            for x in 0..w {
                let r = stripe.wrapping_mul(37).wrapping_add((x & 0x3F) as u8);
                let g = row_lo;
                let b = row_hi
                    .wrapping_mul(85)
                    .wrapping_add(stripe.wrapping_mul(19));
                rgba.extend_from_slice(&[r, g, b, 255]);
            }
        }
        (w, h, rgba)
    }
}

fn slice_rows(doc_rgba: &[u8], width: u32, y_start: u32, slice_h: u32) -> Vec<u8> {
    let row_bytes = width as usize * 4;
    let start = y_start as usize * row_bytes;
    let end = start + slice_h as usize * row_bytes;
    doc_rgba[start..end].to_vec()
}

impl ScrollCaptureProvider for SyntheticScrollCapture {
    fn name(&self) -> &'static str {
        "synthetic"
    }

    fn is_simulated(&self) -> bool {
        true
    }

    fn capture(&self, opts: &ScrollCaptureOptions) -> Result<ScrollCaptureResult, RpcError> {
        const STAGE: &str = "scroll.capture";
        opts.validate_at(STAGE)?;

        let (doc_w, doc_h, doc_rgba) = self.document_rgba();
        let vh = self.viewport_height.clamp(1, doc_h.max(1));
        if vh > opts.max_height_px {
            return Err(RpcError::new(
                ErrorCode::ResourceLimit,
                STAGE,
                format!(
                    "initial viewport height ({vh}) exceeds maxHeightPx ({})",
                    opts.max_height_px
                ),
            )
            .reason("limitAboveCeiling"));
        }

        let max_y = doc_h.saturating_sub(vh);
        let mut y = match opts.direction {
            ScrollDirection::Down => 0,
            ScrollDirection::Up => max_y,
        };

        let mut slices = vec![(doc_w, vh, slice_rows(&doc_rgba, doc_w, y, vh))];
        let mut current_h = vh;
        let mut steps_taken = 0u32;
        let mut duplicates = 0u32;
        let mut stop_reason = "maxSteps";

        while steps_taken < opts.max_steps {
            let next_y = match opts.direction {
                ScrollDirection::Down => y.saturating_add(opts.step_px).min(max_y),
                ScrollDirection::Up => y.saturating_sub(opts.step_px),
            };
            steps_taken += 1;
            let next_slice = slice_rows(&doc_rgba, doc_w, next_y, vh);

            if next_slice == slices.last().expect("non-empty").2 {
                duplicates += 1;
                if duplicates >= opts.stop_on_duplicate {
                    stop_reason = "duplicate";
                    break;
                }
                continue;
            }
            duplicates = 0;

            let prev = &slices.last().expect("non-empty").2;
            let overlap = match opts.direction {
                ScrollDirection::Down => find_vertical_overlap(prev, &next_slice, doc_w, 1, vh),
                ScrollDirection::Up => find_vertical_overlap(&next_slice, prev, doc_w, 1, vh),
            }
            .unwrap_or(0);
            let add_rows = vh - overlap;
            let projected_h = current_h.saturating_add(add_rows);
            if projected_h > opts.max_height_px {
                stop_reason = "maxHeight";
                break;
            }

            slices.push((doc_w, vh, next_slice));
            y = next_y;
            current_h = projected_h;
        }

        if opts.direction == ScrollDirection::Up {
            slices.reverse();
        }

        let (width, height, rgba, overlaps_px) =
            stitch_vertical_rgba(&slices, 1, opts.max_height_px)?;
        let png = encode_rgba_png(width, height, &rgba);
        if png.len() > opts.max_bytes {
            return Err(RpcError::new(
                ErrorCode::ResourceLimit,
                STAGE,
                format!(
                    "captured PNG ({} bytes) exceeds maxBytes ({})",
                    png.len(),
                    opts.max_bytes
                ),
            )
            .reason("maxBytesExceeded"));
        }

        Ok(ScrollCaptureResult {
            width,
            height,
            steps_taken,
            overlaps_px,
            stop_reason: stop_reason.to_string(),
            format: "png".to_string(),
            data_b64: b64(&png),
            byte_len: png.len(),
            simulated: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::unb64;

    #[test]
    fn rgba_png_roundtrip_and_corruption_rejected() {
        let pixels: Vec<u8> = (0..16 * 12 * 4).map(|i| (i * 7) as u8).collect();
        let mut png = encode_rgba_png(16, 12, &pixels);
        let (w, h, decoded) = decode_rgba_png(&png).unwrap();
        assert_eq!((w, h), (16, 12));
        assert_eq!(decoded, pixels);

        let n = png.len();
        png[n - 20] ^= 0x01;
        assert!(decode_rgba_png(&png).is_none());
    }

    #[test]
    fn exact_and_tolerance_vertical_overlap_detection() {
        let doc = SyntheticScrollCapture::new();
        let (w, _h, full) = doc.document_rgba();
        let top = slice_rows(&full, w, 0, 160);
        let bottom = slice_rows(&full, w, 120, 160);

        assert_eq!(find_vertical_overlap(&top, &bottom, w, 16, 160), Some(40));

        // Perturb bottom by +/-1 in one channel to verify tolerance matching.
        let mut perturbed = bottom.clone();
        perturbed[0] = perturbed[0].saturating_add(1);
        assert_eq!(
            find_vertical_overlap(&top, &perturbed, w, 16, 160),
            Some(40)
        );

        // Disjoint slices have no overlap.
        let far = slice_rows(&full, w, 240, 160);
        assert_eq!(find_vertical_overlap(&top, &far, w, 16, 160), None);
    }

    #[test]
    fn synthetic_scroll_capture_stitches_full_480px_and_stops_on_duplicate() {
        let provider = SyntheticScrollCapture::new();
        let opts = ScrollCaptureOptions {
            target: "doc".to_string(),
            direction: ScrollDirection::Down,
            step_px: 120,
            max_steps: 20,
            max_height_px: MAX_HEIGHT_PX_CEILING,
            max_bytes: MAX_BYTES_CEILING,
            stop_on_duplicate: 2,
        };
        let res = provider.capture(&opts).unwrap();
        assert!(res.simulated);
        assert_eq!(res.width, 160);
        assert_eq!(res.height, 480);
        assert_eq!(res.stop_reason, "duplicate");
        assert_eq!(res.overlaps_px, vec![40, 40, 80]);
        assert_eq!(res.steps_taken, 5);
        assert_eq!(res.format, "png");

        let png = unb64(&res.data_b64).unwrap();
        assert_eq!(png.len(), res.byte_len);
        let (pw, ph, rgba) = decode_rgba_png(&png).unwrap();
        assert_eq!((pw, ph), (160, 480));
        assert_eq!(rgba, provider.document_rgba().2);
    }

    #[test]
    fn synthetic_scroll_capture_up_stitches_full_480px() {
        let provider = SyntheticScrollCapture::new();
        let opts = ScrollCaptureOptions {
            target: "doc".to_string(),
            direction: ScrollDirection::Up,
            step_px: 120,
            max_steps: 20,
            max_height_px: MAX_HEIGHT_PX_CEILING,
            max_bytes: MAX_BYTES_CEILING,
            stop_on_duplicate: 2,
        };
        let res = provider.capture(&opts).unwrap();
        assert_eq!(res.width, 160);
        assert_eq!(res.height, 480);
        assert_eq!(res.stop_reason, "duplicate");

        let png = unb64(&res.data_b64).unwrap();
        let (_, _, rgba) = decode_rgba_png(&png).unwrap();
        assert_eq!(rgba, provider.document_rgba().2);
    }

    #[test]
    fn options_and_stitcher_enforce_ceilings_and_bad_params() {
        let base = ScrollCaptureOptions {
            target: "t1".to_string(),
            ..Default::default()
        };
        assert!(base.validate().is_ok());

        for bad in [
            ScrollCaptureOptions {
                target: "".to_string(),
                ..base.clone()
            },
            ScrollCaptureOptions {
                step_px: 0,
                ..base.clone()
            },
            ScrollCaptureOptions {
                max_steps: 0,
                ..base.clone()
            },
            ScrollCaptureOptions {
                max_height_px: 0,
                ..base.clone()
            },
            ScrollCaptureOptions {
                max_bytes: 0,
                ..base.clone()
            },
            ScrollCaptureOptions {
                stop_on_duplicate: 0,
                ..base.clone()
            },
        ] {
            let err = bad.validate().unwrap_err();
            assert_eq!(
                (err.code, err.reason.as_deref()),
                (ErrorCode::BadRequest, Some("badParams"))
            );
        }

        for over in [
            ScrollCaptureOptions {
                max_steps: MAX_STEPS_CEILING + 1,
                ..base.clone()
            },
            ScrollCaptureOptions {
                max_height_px: MAX_HEIGHT_PX_CEILING + 1,
                ..base.clone()
            },
            ScrollCaptureOptions {
                max_bytes: MAX_BYTES_CEILING + 1,
                ..base.clone()
            },
        ] {
            let err = over.validate().unwrap_err();
            assert_eq!(
                (err.code, err.reason.as_deref()),
                (ErrorCode::ResourceLimit, Some("limitAboveCeiling"))
            );
        }

        // Stitcher enforces max_height_px ceiling.
        let doc = SyntheticScrollCapture::new();
        let (w, _, full) = doc.document_rgba();
        let f1 = (w, 160, slice_rows(&full, w, 0, 160));
        let f2 = (w, 160, slice_rows(&full, w, 120, 160));
        let err = stitch_vertical_rgba(&[f1, f2], 16, 200).unwrap_err();
        assert_eq!(
            (err.code, err.reason.as_deref()),
            (ErrorCode::ResourceLimit, Some("limitAboveCeiling"))
        );
    }
}
