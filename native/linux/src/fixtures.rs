//! Fixture rules for the LS-D test windows (design 20-slices, review 09 R-04, review 31 D2). Pure
//! code: no display, no socket. The X11 drawing lives in `fixtures::xwin` and runs only inside the
//! private harness (LS-B). `fixtures::session` holds the private-session check that every binary
//! calls before it connects (review 31 D1).
//!
//! Pixels are 32-bit BGRX, the layout X11 `ZPixmap` uses at depth 24 with LSB byte order.

pub mod session;
pub mod xwin;

/// Size of the `--big` fixture (MF-13 frame size). A solid frame of this size compresses to about
/// 8 KiB, so `--big` uses noise (R-04).
pub const BIG_WIDTH: u16 = 1400;
pub const BIG_HEIGHT: u16 = 1056;
pub const SMALL_WIDTH: u16 = 320;
pub const SMALL_HEIGHT: u16 = 240;
/// Side of the solid centre block that the tests sample (A5, R-04): 200 x 200, centred.
pub const CENTRE_SIDE: u16 = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

/// Colours of one fixture window: the rim colour and the colour of the centre block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Look {
    pub rim: Rgb,
    pub centre: Rgb,
}

/// Rim colour shared by A and B. It differs from both centres, so a sample of the rim can never pass
/// as a centre sample.
pub const RIM: Rgb = Rgb(128, 128, 128);

/// Window "Monio Fixture A": red centre (A5, F-1).
pub const LOOK_A: Look = Look {
    rim: RIM,
    centre: Rgb(255, 0, 0),
};
/// Window "Monio Fixture B": blue centre (A5, F-1). Its centre differs from A.
pub const LOOK_B: Look = Look {
    rim: RIM,
    centre: Rgb(0, 0, 255),
};
/// Executable C (`monio-fixture-x11-other`): solid green, rim and centre the same.
pub const LOOK_C: Look = Look {
    rim: Rgb(0, 255, 0),
    centre: Rgb(0, 255, 0),
};

/// The centre block as `(x, y, width, height)`. The block is `CENTRE_SIDE` square, centred; a frame
/// smaller than the block gives the whole frame.
pub fn centre_rect(width: u16, height: u16) -> (u16, u16, u16, u16) {
    let side_w = CENTRE_SIDE.min(width);
    let side_h = CENTRE_SIDE.min(height);
    ((width - side_w) / 2, (height - side_h) / 2, side_w, side_h)
}

fn in_centre(x: u16, y: u16, width: u16, height: u16) -> bool {
    let (cx, cy, cw, ch) = centre_rect(width, height);
    x >= cx && x < cx + cw && y >= cy && y < cy + ch
}

fn put(buf: &mut [u8], index: usize, rgb: Rgb) {
    buf[index] = rgb.2;
    buf[index + 1] = rgb.1;
    buf[index + 2] = rgb.0;
    buf[index + 3] = 0;
}

/// A solid rim with the centre block in the centre colour.
pub fn solid_frame(width: u16, height: u16, look: Look) -> Vec<u8> {
    let mut buf = vec![0u8; width as usize * height as usize * 4];
    for y in 0..height {
        for x in 0..width {
            let rgb = if in_centre(x, y, width, height) {
                look.centre
            } else {
                look.rim
            };
            put(
                &mut buf,
                (y as usize * width as usize + x as usize) * 4,
                rgb,
            );
        }
    }
    buf
}

/// Incompressible noise everywhere except the centre block, which is solid in `look.centre`.
/// The noise is a xorshift64 stream from `seed`, so the same seed always gives the same pixels.
/// Each channel takes its own byte, so R, G and B are independent.
pub fn noise_frame(width: u16, height: u16, seed: u64, look: Look) -> Vec<u8> {
    let mut state = seed.max(1);
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut buf = vec![0u8; width as usize * height as usize * 4];
    for y in 0..height {
        for x in 0..width {
            let index = (y as usize * width as usize + x as usize) * 4;
            if in_centre(x, y, width, height) {
                put(&mut buf, index, look.centre);
            } else {
                let r = next().to_le_bytes();
                buf[index] = r[0];
                buf[index + 1] = r[1];
                buf[index + 2] = r[2];
                buf[index + 3] = 0;
            }
        }
    }
    buf
}

/// Read one pixel from a BGRX buffer of the given width.
pub fn pixel_at(buf: &[u8], width: u16, x: u16, y: u16) -> Rgb {
    let index = (y as usize * width as usize + x as usize) * 4;
    Rgb(buf[index + 2], buf[index + 1], buf[index])
}

/// A rectangle in X11 coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i16,
    pub y: i16,
    pub width: u16,
    pub height: u16,
}

/// Geometry of the frame window a reparenting WM creates around a client: the frame is the client
/// plus a border on every side, and the client sits inside it at `(border, border)`. `None` when
/// the frame does not fit in the X11 coordinate or size ranges.
pub fn frame_geometry(client: Rect, border: u16) -> Option<Rect> {
    let extra = u32::from(border) * 2;
    let width = u32::from(client.width).checked_add(extra)?;
    let height = u32::from(client.height).checked_add(extra)?;
    let x = i32::from(client.x).checked_sub(i32::from(border))?;
    let y = i32::from(client.y).checked_sub(i32::from(border))?;
    Some(Rect {
        x: i16::try_from(x).ok()?,
        y: i16::try_from(y).ok()?,
        width: u16::try_from(width).ok()?,
        height: u16::try_from(height).ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn deflate_len(data: &[u8]) -> usize {
        let mut enc =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(data).unwrap();
        enc.finish().unwrap().len()
    }

    #[test]
    fn big_noise_frame_is_incompressible_above_the_limit() {
        // The 256 KiB limit in MF-10 A18 and MF-13 F-2 must be reachable by the fixture itself.
        let buf = noise_frame(BIG_WIDTH, BIG_HEIGHT, 1, LOOK_A);
        assert_eq!(buf.len(), BIG_WIDTH as usize * BIG_HEIGHT as usize * 4);
        assert!(deflate_len(&buf) > 256 * 1024, "compressed size too small");
    }

    #[test]
    fn solid_frame_of_the_same_size_compresses_far_below_the_limit() {
        // Negative control: a solid frame is the case R-04 says is wrong for --big.
        let buf = solid_frame(BIG_WIDTH, BIG_HEIGHT, LOOK_A);
        assert!(deflate_len(&buf) < 16 * 1024);
    }

    #[test]
    fn big_noise_frame_has_a_solid_centre_and_noisy_rim() {
        let buf = noise_frame(BIG_WIDTH, BIG_HEIGHT, 7, LOOK_A);
        let (cx, cy, cw, ch) = centre_rect(BIG_WIDTH, BIG_HEIGHT);
        for y in cy..cy + ch {
            for x in cx..cx + cw {
                assert_eq!(pixel_at(&buf, BIG_WIDTH, x, y), LOOK_A.centre);
            }
        }
        let rim: std::collections::HashSet<Rgb> = (0..BIG_WIDTH)
            .map(|x| pixel_at(&buf, BIG_WIDTH, x, 0))
            .collect();
        assert!(rim.len() > 100);
    }

    #[test]
    fn noise_channels_are_independent() {
        // Review 30 survivor: noise with one value in all three channels. Count pixels whose R, G and
        // B are not all equal; for independent channels nearly every noise pixel qualifies.
        let buf = noise_frame(BIG_WIDTH, BIG_HEIGHT, 3, LOOK_A);
        let differing = buf
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| !(p[0] == p[1] && p[1] == p[2]))
            .count();
        assert!(differing > (BIG_WIDTH as usize * BIG_HEIGHT as usize) * 9 / 10);
    }

    #[test]
    fn noise_is_deterministic_per_seed_and_differs_across_seeds() {
        assert_eq!(
            noise_frame(320, 240, 9, LOOK_B),
            noise_frame(320, 240, 9, LOOK_B)
        );
        assert_ne!(
            noise_frame(320, 240, 9, LOOK_B),
            noise_frame(320, 240, 10, LOOK_B)
        );
    }

    #[test]
    fn pixel_bytes_are_blue_green_red_then_padding() {
        // Review 30/31: a raw byte-order test. Red must be bytes [0, 0, 255, 0] (B, G, R, X).
        let buf = solid_frame(SMALL_WIDTH, SMALL_HEIGHT, LOOK_A);
        let (cx, cy, _, _) = centre_rect(SMALL_WIDTH, SMALL_HEIGHT);
        let index = (cy as usize * SMALL_WIDTH as usize + cx as usize) * 4;
        assert_eq!(&buf[index..index + 4], &[0, 0, 255, 0]);
        let blue_index = index;
        let b = solid_frame(SMALL_WIDTH, SMALL_HEIGHT, LOOK_B);
        assert_eq!(&b[blue_index..blue_index + 4], &[255, 0, 0, 0]);
    }

    #[test]
    fn window_a_and_b_are_titled_apart_by_their_centres() {
        let a = solid_frame(SMALL_WIDTH, SMALL_HEIGHT, LOOK_A);
        let b = solid_frame(SMALL_WIDTH, SMALL_HEIGHT, LOOK_B);
        let (cx, cy, _, _) = centre_rect(SMALL_WIDTH, SMALL_HEIGHT);
        assert_eq!(pixel_at(&a, SMALL_WIDTH, cx, cy), Rgb(255, 0, 0));
        assert_eq!(pixel_at(&b, SMALL_WIDTH, cx, cy), Rgb(0, 0, 255));
        assert_eq!(pixel_at(&a, SMALL_WIDTH, 0, 0), RIM);
        assert_eq!(pixel_at(&b, SMALL_WIDTH, 0, 0), RIM);
    }

    #[test]
    fn executable_c_is_distinct_from_a_and_b_in_frame_and_centre() {
        let c = solid_frame(SMALL_WIDTH, SMALL_HEIGHT, LOOK_C);
        assert_eq!(pixel_at(&c, SMALL_WIDTH, 0, 0), LOOK_C.rim);
        for look in [LOOK_A, LOOK_B] {
            assert_ne!(LOOK_C.rim, look.rim);
            assert_ne!(LOOK_C.centre, look.centre);
        }
    }

    #[test]
    fn centre_is_the_200_square_block_in_the_middle() {
        assert_eq!(centre_rect(BIG_WIDTH, BIG_HEIGHT), (600, 428, 200, 200));
        assert_eq!(centre_rect(SMALL_WIDTH, SMALL_HEIGHT), (60, 20, 200, 200));
        assert_eq!(centre_rect(100, 80), (0, 0, 100, 80));
    }

    #[test]
    fn frame_geometry_adds_the_border_and_places_the_client_inside() {
        let client = Rect {
            x: 100,
            y: 50,
            width: 300,
            height: 200,
        };
        assert_eq!(
            frame_geometry(client, 4),
            Some(Rect {
                x: 96,
                y: 46,
                width: 308,
                height: 208
            })
        );
        assert_eq!(frame_geometry(client, 0), Some(client));
    }

    #[test]
    fn frame_geometry_refuses_overflow_instead_of_wrapping() {
        let edge = Rect {
            x: 0,
            y: 0,
            width: u16::MAX,
            height: 10,
        };
        assert_eq!(frame_geometry(edge, 1), None);
        let far_left = Rect {
            x: i16::MIN,
            y: 0,
            width: 10,
            height: 10,
        };
        assert_eq!(frame_geometry(far_left, 1), None);
    }
}
