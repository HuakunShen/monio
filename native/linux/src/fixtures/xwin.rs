//! X11 drawing for the fixture binaries (pure-Rust x11rb, no libX11). Compiled everywhere on Linux,
//! but run only inside the private harness (LS-B, R-03). Nothing here is called by a test that runs
//! on a desktop.
//!
//! Connections always use a display name that `fixtures::session` has already validated. Pixels are
//! painted only from an `Expose` event, and the caller gets control back only after a round trip
//! confirms the server has processed the drawing (review 31 D5).

use x11rb::COPY_FROM_PARENT;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ConnectionExt, CreateGCAux, CreateWindowAux, EventMask,
    ImageFormat, ImageOrder, PropMode, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

/// Largest pixel payload per `PutImage` request. It stays well under the core request limit
/// (about 256 KiB), so the fixtures never need the BIG-REQUESTS extension.
const MAX_CHUNK_BYTES: usize = 200 * 1024;

pub struct Session {
    pub conn: RustConnection,
    pub root: Window,
    pub depth: u8,
    pub visual: u32,
}

pub type XResult<T> = Result<T, Box<dyn std::error::Error>>;

/// A window that is painted on `Expose`.
pub struct Target {
    pub win: Window,
    pub width: u16,
    pub height: u16,
    pub pixels: Vec<u8>,
}

/// Connect to `display`, which must be a name `fixtures::session` has validated. The server must be
/// LSB-first, use 32 bits per pixel at depth 24, and have 8-bit RGB masks for its root visual. Any
/// other setup is refused.
pub fn connect(display: &str) -> XResult<Session> {
    let (conn, screen_num) = x11rb::connect(Some(display))?;
    let setup = conn.setup();
    if setup.image_byte_order != ImageOrder::LSB_FIRST {
        return Err("server image byte order is not LSB-first".into());
    }
    let screen = &setup.roots[screen_num];
    if screen.root_depth != 24 {
        return Err(format!("unsupported root depth {}, need 24", screen.root_depth).into());
    }
    let format = setup
        .pixmap_formats
        .iter()
        .find(|f| f.depth == 24)
        .ok_or("no pixmap format for depth 24")?;
    if format.bits_per_pixel != 32 {
        return Err(format!(
            "depth 24 uses {} bits per pixel, need 32",
            format.bits_per_pixel
        )
        .into());
    }
    let visual = screen
        .allowed_depths
        .iter()
        .filter(|d| d.depth == 24)
        .flat_map(|d| d.visuals.iter())
        .find(|v| v.visual_id == screen.root_visual)
        .ok_or("root visual not found")?;
    if (visual.red_mask, visual.green_mask, visual.blue_mask) != (0xff_0000, 0xff_00, 0xff) {
        return Err("root visual masks are not 8-bit RGB".into());
    }
    Ok(Session {
        root: screen.root,
        depth: screen.root_depth,
        visual: screen.root_visual,
        conn,
    })
}

/// Create a top-level window at `(x, y)` with the given title and map it. Its content is painted
/// later, on `Expose`.
pub fn create_window(
    s: &Session,
    title: &str,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
) -> XResult<Window> {
    let win = s.conn.generate_id()?;
    let aux = CreateWindowAux::new().event_mask(EventMask::EXPOSURE | EventMask::STRUCTURE_NOTIFY);
    s.conn.create_window(
        COPY_FROM_PARENT as u8,
        win,
        s.root,
        x,
        y,
        width,
        height,
        0,
        WindowClass::INPUT_OUTPUT,
        s.visual,
        &aux,
    )?;
    s.conn.change_property8(
        PropMode::REPLACE,
        win,
        AtomEnum::WM_NAME,
        AtomEnum::STRING,
        title.as_bytes(),
    )?;
    s.conn.map_window(win)?;
    s.conn.flush()?;
    Ok(win)
}

/// Fill a window with BGRX pixels, sent in row strips under `MAX_CHUNK_BYTES`. The caller decides
/// when to flush; `paint_when_exposed` syncs.
pub fn paint(s: &Session, win: Window, width: u16, height: u16, pixels: &[u8]) -> XResult<()> {
    let gc = s.conn.generate_id()?;
    s.conn.create_gc(gc, win, &CreateGCAux::new())?;
    let row_bytes = usize::from(width) * 4;
    let rows_per_chunk = (MAX_CHUNK_BYTES / row_bytes).max(1);
    let mut y = 0usize;
    while y < usize::from(height) {
        let rows = rows_per_chunk.min(usize::from(height) - y);
        let start = y * row_bytes;
        let end = start + rows * row_bytes;
        s.conn.put_image(
            ImageFormat::Z_PIXMAP,
            win,
            gc,
            width,
            rows as u16,
            0,
            y as i16,
            0,
            s.depth,
            &pixels[start..end],
        )?;
        y += rows;
    }
    s.conn.free_gc(gc)?;
    Ok(())
}

/// Wait until the server has processed every request sent so far.
pub fn sync(s: &Session) -> XResult<()> {
    s.conn.get_input_focus()?.reply()?;
    Ok(())
}

fn handle(s: &Session, event: Event, targets: &[Target], painted: &mut [bool]) -> XResult<()> {
    match event {
        Event::Expose(e) if e.count == 0 => {
            if let Some(i) = targets.iter().position(|t| t.win == e.window) {
                let t = &targets[i];
                paint(s, t.win, t.width, t.height, &t.pixels)?;
                s.conn.flush()?;
                if let Some(flag) = painted.get_mut(i) {
                    *flag = true;
                }
            }
        }
        Event::Error(err) => return Err(format!("X error: {err:?}").into()),
        _ => {}
    }
    Ok(())
}

/// Paint every target on `Expose` until each has been painted once, then sync. Only after this
/// returns may the caller print READY.
pub fn paint_when_exposed(s: &Session, targets: &[Target]) -> XResult<()> {
    let mut painted = vec![false; targets.len()];
    while !painted.iter().all(|p| *p) {
        let event = s.conn.wait_for_event()?;
        handle(s, event, targets, &mut painted)?;
    }
    sync(s)
}

/// Keep repainting on `Expose` until the connection ends. The error that ends the loop is returned,
/// so the binary exits instead of lingering after its X server is gone.
pub fn serve(s: &Session, targets: &[Target]) -> XResult<()> {
    let mut painted = vec![false; targets.len()];
    loop {
        let event = s.conn.wait_for_event()?;
        handle(s, event, targets, &mut painted)?;
    }
}

/// Select property and structure events on `win` (used by the WM for its client windows).
pub fn watch_properties(s: &Session, win: Window) -> XResult<()> {
    let aux = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
    s.conn.change_window_attributes(win, &aux)?;
    Ok(())
}
