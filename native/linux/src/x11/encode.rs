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
    let mut buf = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut buf, w as u32, h as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        enc.set_filter(png::Filter::Sub);
        let mut writer = enc.write_header()?;
        writer.write_image_data(rgb)?;
    }
    Ok(buf)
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
}
