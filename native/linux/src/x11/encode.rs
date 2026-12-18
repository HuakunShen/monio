//! Pixel conversion and PNG encoding for window frames (pure, no X connection).
//!
//! X delivers a 24-bit window as 32-bit little-endian pixels `B G R X`. The frame payload is an
//! 8-bit RGB PNG: the unused byte is dropped (a depth-32 window's alpha is ignored too).

/// Payload size that still fits one JSON-RPC control frame (256 KiB, base64 and JSON included).
pub const CONTROL_FIT_BYTES: usize = 150_000;

/// `B G R X` rows (`stride` bytes apart) to tightly packed `R G B`.
pub fn bgrx_to_rgb(src: &[u8], w: usize, h: usize, stride: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(w * h * 3);
    for row in 0..h {
        let line = &src[row * stride..row * stride + w * 4];
        for px in line.as_chunks::<4>().0 {
            out.extend_from_slice(&[px[2], px[1], px[0]]);
        }
    }
    out
}

/// Halve each side with a 2x2 box average (an odd last row or column averages what exists).
/// A 1-pixel side stays 1.
pub fn downscale2(rgb: &[u8], w: usize, h: usize) -> (Vec<u8>, usize, usize) {
    let (nw, nh) = (w.div_ceil(2), h.div_ceil(2));
    let mut out = Vec::with_capacity(nw * nh * 3);
    for y in 0..nh {
        for x in 0..nw {
            let mut sum = [0u32; 3];
            let mut n = 0u32;
            for dy in 0..2 {
                for dx in 0..2 {
                    let (sx, sy) = (x * 2 + dx, y * 2 + dy);
                    if sx < w && sy < h {
                        let i = (sy * w + sx) * 3;
                        for (c, s) in sum.iter_mut().enumerate() {
                            *s += u32::from(rgb[i + c]);
                        }
                        n += 1;
                    }
                }
            }
            out.extend(sum.iter().map(|s| ((s + n / 2) / n) as u8));
        }
    }
    (out, nw, nh)
}

pub fn encode_png(rgb: &[u8], w: usize, h: usize) -> Result<Vec<u8>, png::EncodingError> {
    encode_png_with_compression(rgb, w, h, png::Compression::Fast)
}

pub fn encode_png_with_compression(
    rgb: &[u8],
    w: usize,
    h: usize,
    compression: png::Compression,
) -> Result<Vec<u8>, png::EncodingError> {
    let mut buf = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut buf, w as u32, h as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(compression);
        enc.set_filter(png::Filter::Sub);
        let mut writer = enc.write_header()?;
        writer.write_image_data(rgb)?;
    }
    Ok(buf)
}

/// Pure-Rust baseline JFIF/JPEG encoder (4:4:4 YCbCr, ITU-T T.81 Annex K tables).
/// Produces a valid baseline JPEG for `rgb` (`w * h * 3` bytes) at `quality` in `1..=100`.
pub fn encode_jpeg(rgb: &[u8], w: usize, h: usize, quality: u8) -> Result<Vec<u8>, &'static str> {
    if w == 0 || h == 0 || w > u16::MAX as usize || h > u16::MAX as usize {
        return Err("jpeg dimensions must be in 1..=65535");
    }
    if rgb.len() < w * h * 3 {
        return Err("rgb buffer shorter than w * h * 3");
    }
    let q = u32::from(quality.clamp(1, 100));
    let scale = if q < 50 { 5000 / q } else { 200 - q * 2 };
    let qt_y = scale_qtable(&STD_LUMINANCE_QT, scale);
    let qt_c = scale_qtable(&STD_CHROMINANCE_QT, scale);

    let dc_y = build_huff_table(&STD_DC_LUM_BITS, &STD_DC_LUM_VALS);
    let ac_y = build_huff_table(&STD_AC_LUM_BITS, &STD_AC_LUM_VALS);
    let dc_c = build_huff_table(&STD_DC_CHROM_BITS, &STD_DC_CHROM_VALS);
    let ac_c = build_huff_table(&STD_AC_CHROM_BITS, &STD_AC_CHROM_VALS);

    let cos_tbl = build_cos_table();
    let mut out = Vec::with_capacity((w * h).max(1024));

    // SOI
    out.extend_from_slice(&[0xFF, 0xD8]);
    // APP0 (JFIF 1.01)
    out.extend_from_slice(&[
        0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x01, 0x00, 0x00, 0x01, 0x00,
        0x01, 0x00, 0x00,
    ]);
    // DQT (table 0 = lum, table 1 = chrom)
    write_dqt(&mut out, 0, &qt_y);
    write_dqt(&mut out, 1, &qt_c);
    // SOF0 (Baseline DCT, 8-bit, 3 components, 1x1 4:4:4 sampling)
    out.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 8]);
    out.extend_from_slice(&(h as u16).to_be_bytes());
    out.extend_from_slice(&(w as u16).to_be_bytes());
    out.extend_from_slice(&[3, 1, 0x11, 0, 2, 0x11, 1, 3, 0x11, 1]);
    // DHT
    write_dht(&mut out, 0x00, &STD_DC_LUM_BITS, &STD_DC_LUM_VALS);
    write_dht(&mut out, 0x10, &STD_AC_LUM_BITS, &STD_AC_LUM_VALS);
    write_dht(&mut out, 0x01, &STD_DC_CHROM_BITS, &STD_DC_CHROM_VALS);
    write_dht(&mut out, 0x11, &STD_AC_CHROM_BITS, &STD_AC_CHROM_VALS);
    // SOS
    out.extend_from_slice(&[
        0xFF, 0xDA, 0x00, 0x0C, 3, 1, 0x00, 2, 0x11, 3, 0x11, 0x00, 0x3F, 0x00,
    ]);

    let mut bw = BitWriter::new(&mut out);
    let (mut prev_dc_y, mut prev_dc_cb, mut prev_dc_cr) = (0i32, 0i32, 0i32);
    let mut blk_y = [0.0f32; 64];
    let mut blk_cb = [0.0f32; 64];
    let mut blk_cr = [0.0f32; 64];

    for by in (0..h).step_by(8) {
        for bx in (0..w).step_by(8) {
            for dy in 0..8 {
                let sy = (by + dy).min(h - 1);
                for dx in 0..8 {
                    let sx = (bx + dx).min(w - 1);
                    let idx = (sy * w + sx) * 3;
                    let r = f32::from(rgb[idx]);
                    let g = f32::from(rgb[idx + 1]);
                    let b = f32::from(rgb[idx + 2]);
                    let off = dy * 8 + dx;
                    blk_y[off] = 0.299 * r + 0.587 * g + 0.114 * b - 128.0;
                    blk_cb[off] = -0.168_736 * r - 0.331_264 * g + 0.5 * b;
                    blk_cr[off] = 0.5 * r - 0.418_688 * g - 0.081_312 * b;
                }
            }
            prev_dc_y = encode_block(&mut bw, &blk_y, &cos_tbl, &qt_y, prev_dc_y, &dc_y, &ac_y);
            prev_dc_cb = encode_block(&mut bw, &blk_cb, &cos_tbl, &qt_c, prev_dc_cb, &dc_c, &ac_c);
            prev_dc_cr = encode_block(&mut bw, &blk_cr, &cos_tbl, &qt_c, prev_dc_cr, &dc_c, &ac_c);
        }
    }
    bw.flush();
    // EOI
    out.extend_from_slice(&[0xFF, 0xD9]);
    Ok(out)
}

const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

const STD_LUMINANCE_QT: [u8; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56,
    14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113,
    92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];

const STD_CHROMINANCE_QT: [u8; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99, 24, 26, 56, 99, 99, 99, 99, 99,
    47, 66, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
];

const STD_DC_LUM_BITS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
const STD_DC_LUM_VALS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
const STD_DC_CHROM_BITS: [u8; 16] = [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0];
const STD_DC_CHROM_VALS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];

const STD_AC_LUM_BITS: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7D];
const STD_AC_LUM_VALS: [u8; 162] = [
    0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07,
    0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xA1, 0x08, 0x23, 0x42, 0xB1, 0xC1, 0x15, 0x52, 0xD1, 0xF0,
    0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0A, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x25, 0x26, 0x27, 0x28,
    0x29, 0x2A, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
    0x4A, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6A, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7A, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89,
    0x8A, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9A, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7,
    0xA8, 0xA9, 0xAA, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7, 0xB8, 0xB9, 0xBA, 0xC2, 0xC3, 0xC4, 0xC5,
    0xC6, 0xC7, 0xC8, 0xC9, 0xCA, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6, 0xD7, 0xD8, 0xD9, 0xDA, 0xE1, 0xE2,
    0xE3, 0xE4, 0xE5, 0xE6, 0xE7, 0xE8, 0xE9, 0xEA, 0xF1, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8,
    0xF9, 0xFA,
];

const STD_AC_CHROM_BITS: [u8; 16] = [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 0x77];
const STD_AC_CHROM_VALS: [u8; 162] = [
    0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71,
    0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xA1, 0xB1, 0xC1, 0x09, 0x23, 0x33, 0x52, 0xF0,
    0x15, 0x62, 0x72, 0xD1, 0x0A, 0x16, 0x24, 0x34, 0xE1, 0x25, 0xF1, 0x17, 0x18, 0x19, 0x1A, 0x26,
    0x27, 0x28, 0x29, 0x2A, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48,
    0x49, 0x4A, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68,
    0x69, 0x6A, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7A, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87,
    0x88, 0x89, 0x8A, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9A, 0xA2, 0xA3, 0xA4, 0xA5,
    0xA6, 0xA7, 0xA8, 0xA9, 0xAA, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7, 0xB8, 0xB9, 0xBA, 0xC2, 0xC3,
    0xC4, 0xC5, 0xC6, 0xC7, 0xC8, 0xC9, 0xCA, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6, 0xD7, 0xD8, 0xD9, 0xDA,
    0xE2, 0xE3, 0xE4, 0xE5, 0xE6, 0xE7, 0xE8, 0xE9, 0xEA, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8,
    0xF9, 0xFA,
];

fn scale_qtable(base: &[u8; 64], scale: u32) -> [u8; 64] {
    let mut out = [0u8; 64];
    for (i, &v) in base.iter().enumerate() {
        let s = (u32::from(v) * scale + 50) / 100;
        out[i] = s.clamp(1, 255) as u8;
    }
    out
}

fn write_dqt(out: &mut Vec<u8>, id: u8, qt: &[u8; 64]) {
    out.extend_from_slice(&[0xFF, 0xDB, 0x00, 67, id]);
    for &idx in &ZIGZAG {
        out.push(qt[idx]);
    }
}

fn write_dht(out: &mut Vec<u8>, info: u8, bits: &[u8; 16], vals: &[u8]) {
    let len = (2 + 1 + 16 + vals.len()) as u16;
    out.extend_from_slice(&[0xFF, 0xC4]);
    out.extend_from_slice(&len.to_be_bytes());
    out.push(info);
    out.extend_from_slice(bits);
    out.extend_from_slice(vals);
}

fn build_huff_table(bits: &[u8; 16], vals: &[u8]) -> [(u16, u8); 256] {
    let mut tbl = [(0u16, 0u8); 256];
    let mut code = 0u16;
    let mut vi = 0usize;
    for (len_minus_1, &count) in bits.iter().enumerate() {
        let len = (len_minus_1 + 1) as u8;
        for _ in 0..count {
            tbl[usize::from(vals[vi])] = (code, len);
            code = code.wrapping_add(1);
            vi += 1;
        }
        code <<= 1;
    }
    tbl
}

fn build_cos_table() -> [[f32; 8]; 8] {
    let mut t = [[0.0f32; 8]; 8];
    for (u, row) in t.iter_mut().enumerate() {
        let cu = if u == 0 {
            std::f32::consts::FRAC_1_SQRT_2
        } else {
            1.0
        };
        for (x, cell) in row.iter_mut().enumerate() {
            let angle = (2.0 * (x as f32) + 1.0) * (u as f32) * std::f32::consts::PI / 16.0;
            *cell = 0.5 * cu * angle.cos();
        }
    }
    t
}

struct BitWriter<'a> {
    out: &'a mut Vec<u8>,
    buf: u32,
    bits: u8,
}

impl<'a> BitWriter<'a> {
    fn new(out: &'a mut Vec<u8>) -> Self {
        Self {
            out,
            buf: 0,
            bits: 0,
        }
    }

    fn write_bits(&mut self, val: u16, n: u8) {
        if n == 0 {
            return;
        }
        self.buf = (self.buf << n) | u32::from(val & ((1u32 << n) - 1) as u16);
        self.bits += n;
        while self.bits >= 8 {
            self.bits -= 8;
            let byte = ((self.buf >> self.bits) & 0xFF) as u8;
            self.out.push(byte);
            if byte == 0xFF {
                self.out.push(0x00);
            }
        }
    }

    fn flush(&mut self) {
        if self.bits > 0 {
            let pad = 8 - self.bits;
            self.write_bits((1u16 << pad) - 1, pad);
        }
    }
}

fn bit_category(v: i32) -> (u8, u16) {
    if v == 0 {
        return (0, 0);
    }
    let abs = v.unsigned_abs();
    let cat = (32 - abs.leading_zeros()) as u8;
    let bits = if v > 0 {
        v as u16
    } else {
        (v - 1) as u16 & ((1u16 << cat) - 1)
    };
    (cat, bits)
}

fn encode_block(
    bw: &mut BitWriter<'_>,
    block: &[f32; 64],
    cos_tbl: &[[f32; 8]; 8],
    qt: &[u8; 64],
    prev_dc: i32,
    dc_tbl: &[(u16, u8); 256],
    ac_tbl: &[(u16, u8); 256],
) -> i32 {
    // Separable 2D DCT: rows then columns.
    let mut tmp = [0.0f32; 64];
    for r in 0..8 {
        for (u, cos_u) in cos_tbl.iter().enumerate() {
            let mut sum = 0.0f32;
            for (x, &cu) in cos_u.iter().enumerate() {
                sum += block[r * 8 + x] * cu;
            }
            tmp[r * 8 + u] = sum;
        }
    }
    let mut dct = [0i32; 64];
    for c in 0..8 {
        for (v, cos_v) in cos_tbl.iter().enumerate() {
            let mut sum = 0.0f32;
            for (y, &cv) in cos_v.iter().enumerate() {
                sum += tmp[y * 8 + c] * cv;
            }
            let idx = v * 8 + c;
            dct[idx] = (sum / f32::from(qt[idx])).round() as i32;
        }
    }

    let dc = dct[0].clamp(-1023, 1023);
    let diff = dc - prev_dc;
    let (dc_cat, dc_bits) = bit_category(diff);
    let (hcode, hlen) = dc_tbl[usize::from(dc_cat)];
    bw.write_bits(hcode, hlen);
    bw.write_bits(dc_bits, dc_cat);

    let mut last_nz = 63usize;
    while last_nz > 0 && dct[ZIGZAG[last_nz]] == 0 {
        last_nz -= 1;
    }
    let mut zero_run = 0u8;
    for &zz in &ZIGZAG[1..=last_nz] {
        let coef = dct[zz].clamp(-1023, 1023);
        if coef == 0 {
            zero_run += 1;
            if zero_run == 16 {
                let (hc, hl) = ac_tbl[0xF0];
                bw.write_bits(hc, hl);
                zero_run = 0;
            }
        } else {
            let (cat, bits) = bit_category(coef);
            let sym = (zero_run << 4) | cat;
            let (hc, hl) = ac_tbl[usize::from(sym)];
            bw.write_bits(hc, hl);
            bw.write_bits(bits, cat);
            zero_run = 0;
        }
    }
    if last_nz < 63 {
        let (hc, hl) = ac_tbl[0x00]; // EOB
        bw.write_bits(hc, hl);
    }
    dc
}

/// A PNG of the picture. With `limit`, the picture is halved (box average) until the PNG fits, or
/// until it is 1x1. Returns the bytes and the size of the picture they hold.
pub fn fit_png(
    mut rgb: Vec<u8>,
    mut w: usize,
    mut h: usize,
    limit: Option<usize>,
) -> Result<(Vec<u8>, [u32; 2]), png::EncodingError> {
    loop {
        let png = encode_png(&rgb, w, h)?;
        let fits = limit.is_none_or(|l| png.len() <= l);
        if fits || (w == 1 && h == 1) {
            return Ok((png, [w as u32, h as u32]));
        }
        (rgb, w, h) = downscale2(&rgb, w, h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgrx_becomes_rgb_and_honours_stride() {
        // 2x2 with a 12-byte stride (4 bytes of padding per row)
        let src = [
            1, 2, 3, 0, 4, 5, 6, 0, 9, 9, 9, 9, //
            7, 8, 9, 0, 10, 11, 12, 0, 9, 9, 9, 9,
        ];
        assert_eq!(
            bgrx_to_rgb(&src, 2, 2, 12),
            vec![3, 2, 1, 6, 5, 4, 9, 8, 7, 12, 11, 10]
        );
    }

    #[test]
    fn downscale_averages_and_keeps_odd_edges() {
        let px = |v: u8| [v, v, v];
        let mut rgb = vec![];
        for v in [0u8, 100, 200] {
            rgb.extend(px(v));
        } // 3x1 row
        let (out, w, h) = downscale2(&rgb, 3, 1);
        assert_eq!((w, h), (2, 1));
        assert_eq!(&out[..3], &[50, 50, 50]);
        assert_eq!(&out[3..], &[200, 200, 200]);
        let (one, w, h) = downscale2(&[7, 7, 7], 1, 1);
        assert_eq!((w, h, one), (1, 1, vec![7, 7, 7]));
    }

    #[test]
    fn fit_halves_noise_until_it_fits_and_full_keeps_the_size() {
        // xorshift noise does not compress
        let (w, h) = (400usize, 300usize);
        let mut s = 0x2545_F491_4F6C_DD1Du64;
        let rgb: Vec<u8> = (0..w * h * 3)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                s as u8
            })
            .collect();
        let (full, size) = fit_png(rgb.clone(), w, h, None).unwrap();
        assert_eq!(size, [400, 300]);
        assert!(full.len() > CONTROL_FIT_BYTES);
        let (small, size) = fit_png(rgb, w, h, Some(CONTROL_FIT_BYTES)).unwrap();
        assert!(small.len() <= CONTROL_FIT_BYTES, "{}", small.len());
        assert!(size[0] < 400 && size[1] < 300);
    }

    #[test]
    fn png_round_trips() {
        let rgb: Vec<u8> = (0..4 * 3 * 3).map(|i| (i * 7) as u8).collect();
        let bytes = encode_png(&rgb, 4, 3).unwrap();
        let mut r = png::Decoder::new(std::io::Cursor::new(bytes))
            .read_info()
            .unwrap();
        let mut buf = vec![0; r.output_buffer_size().unwrap()];
        let info = r.next_frame(&mut buf).unwrap();
        assert_eq!((info.width, info.height), (4, 3));
        assert_eq!(&buf[..info.buffer_size()], &rgb[..]);
    }

    #[test]
    fn jpeg_has_valid_jfif_framing_and_scales_with_quality() {
        let (w, h) = (37usize, 29usize);
        let mut rgb = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            for x in 0..w {
                rgb.extend_from_slice(&[(x * 7) as u8, (y * 9) as u8, ((x + y) * 5) as u8]);
            }
        }
        let hi = encode_jpeg(&rgb, w, h, 90).unwrap();
        let lo = encode_jpeg(&rgb, w, h, 35).unwrap();
        assert_eq!(&hi[..2], &[0xFF, 0xD8]);
        assert_eq!(&hi[hi.len() - 2..], &[0xFF, 0xD9]);
        assert_eq!(&hi[6..11], b"JFIF\0");
        assert!(
            lo.len() <= hi.len(),
            "lower quality should not grow: lo={} hi={}",
            lo.len(),
            hi.len()
        );
    }
}
