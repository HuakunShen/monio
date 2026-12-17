//! X11 drawing for the fixture binaries (pure-Rust x11rb, no libX11). Compiled everywhere on Linux,
//! but run only inside the harness (LS-B, R-03). Nothing here is called by a test.

use x11rb::COPY_FROM_PARENT;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt, CreateGCAux, CreateWindowAux, EventMask, ImageFormat, PropMode,
    Window, WindowClass,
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

/// Connect to `$DISPLAY`. Only the fixture binaries call this, and only after their argument
/// checks pass.
pub fn connect() -> XResult<Session> {
    let (conn, screen_num) = x11rb::connect(None)?;
    let screen = &conn.setup().roots[screen_num];
    if screen.root_depth != 24 {
        return Err(format!("unsupported root depth {}, need 24", screen.root_depth).into());
    }
    Ok(Session {
        root: screen.root,
        depth: screen.root_depth,
        visual: screen.root_visual,
        conn,
    })
}

/// Create and map a top-level window of the given size with a title.
pub fn create_window(s: &Session, width: u16, height: u16, title: &str) -> XResult<Window> {
    let win = s.conn.generate_id()?;
    let aux = CreateWindowAux::new().event_mask(EventMask::EXPOSURE | EventMask::STRUCTURE_NOTIFY);
    s.conn.create_window(
        COPY_FROM_PARENT as u8,
        win,
        s.root,
        100,
        100,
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

/// Fill the whole window with BGRX pixels, sent in row strips under `MAX_CHUNK_BYTES`.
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
    s.conn.flush()?;
    Ok(())
}

/// Destroy a window the fixture created.
pub fn destroy(s: &Session, win: Window) -> XResult<()> {
    s.conn.destroy_window(win)?;
    s.conn.flush()?;
    Ok(())
}
