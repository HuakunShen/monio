//! Top-level window enumeration on an X server (read-only requests).
//!
//! A window manager wraps each client in a frame that is the root's child. A client is found by its
//! `WM_STATE` property (set by every ICCCM window manager), in the frame or one level below it. With
//! no window manager the root's child itself is the client; it counts when it has a name.
//! Unmapped windows, override-redirect windows (menus, tooltips) and frames with no client are not listed.

use x11rb::errors::ReplyError;
use x11rb::protocol::xproto::{self, AtomEnum, ConnectionExt, MapState, Window};
use x11rb::rust_connection::RustConnection;

pub(crate) struct Atoms {
    pub net_wm_name: u32,
    pub utf8_string: u32,
    pub wm_state: u32,
    pub net_wm_pid: u32,
}

impl Atoms {
    pub fn intern(conn: &RustConnection) -> Result<Self, ReplyError> {
        let get = |n: &[u8]| conn.intern_atom(false, n);
        let (a, b, c, d) = (
            get(b"_NET_WM_NAME")?,
            get(b"UTF8_STRING")?,
            get(b"WM_STATE")?,
            get(b"_NET_WM_PID")?,
        );
        Ok(Self {
            net_wm_name: a.reply()?.atom,
            utf8_string: b.reply()?.atom,
            wm_state: c.reply()?.atom,
            net_wm_pid: d.reply()?.atom,
        })
    }
}

#[derive(Debug, Clone)]
pub(crate) struct WinInfo {
    pub id: Window,
    pub title: String,
    pub app: String,
    pub size: [u32; 2],
    /// Class, pid and host of the client: when it changes under the same XID, the XID was reused.
    pub fingerprint: String,
}

fn clean(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(max).collect()
}

fn property(
    conn: &RustConnection,
    win: Window,
    prop: impl Into<u32>,
    ty: impl Into<u32>,
    max_words: u32,
) -> Option<xproto::GetPropertyReply> {
    conn.get_property(false, win, prop, ty, 0, max_words)
        .ok()?
        .reply()
        .ok()
}

fn has_property(conn: &RustConnection, win: Window, prop: u32) -> bool {
    property(conn, win, prop, AtomEnum::ANY, 0).is_some_and(|r| r.type_ != 0)
}

fn title_of(conn: &RustConnection, at: &Atoms, win: Window) -> String {
    if let Some(r) = property(conn, win, at.net_wm_name, at.utf8_string, 256)
        && r.type_ == at.utf8_string
    {
        return clean(&String::from_utf8_lossy(&r.value), 256);
    }
    match property(conn, win, AtomEnum::WM_NAME, AtomEnum::ANY, 256) {
        // STRING is ISO 8859-1: every byte is the code point of the same value.
        Some(r) if r.type_ == u32::from(AtomEnum::STRING) => {
            clean(&r.value.iter().map(|&b| b as char).collect::<String>(), 256)
        }
        Some(r) => clean(&String::from_utf8_lossy(&r.value), 256),
        None => String::new(),
    }
}

/// `(instance, class)` from `WM_CLASS`.
fn class_of(conn: &RustConnection, win: Window) -> (String, String) {
    let Some(r) = property(conn, win, AtomEnum::WM_CLASS, AtomEnum::STRING, 64) else {
        return Default::default();
    };
    let mut parts = r
        .value
        .split(|&b| b == 0)
        .map(|p| clean(&String::from_utf8_lossy(p), 128));
    (
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default(),
    )
}

fn viewable(conn: &RustConnection, win: Window) -> Option<bool> {
    let a = conn.get_window_attributes(win).ok()?.reply().ok()?;
    Some(a.map_state == MapState::VIEWABLE && !a.override_redirect)
}

fn children(conn: &RustConnection, win: Window) -> Vec<Window> {
    conn.query_tree(win)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| r.children)
        .unwrap_or_default()
}

/// The client behind a root child, if there is one.
fn client_of(conn: &RustConnection, at: &Atoms, top: Window) -> Option<Window> {
    if has_property(conn, top, at.wm_state) {
        return Some(top);
    }
    for c in children(conn, top) {
        if has_property(conn, c, at.wm_state) {
            return Some(c);
        }
    }
    // No window manager: a named top-level window is its own client.
    (!title_of(conn, at, top).is_empty()).then_some(top)
}

/// Describe one window; `None` when it is gone or not viewable.
pub(crate) fn describe(conn: &RustConnection, at: &Atoms, client: Window) -> Option<WinInfo> {
    if !viewable(conn, client).unwrap_or(false) {
        return None;
    }
    let g = conn.get_geometry(client).ok()?.reply().ok()?;
    let (instance, class) = class_of(conn, client);
    let pid = property(conn, client, at.net_wm_pid, AtomEnum::CARDINAL, 1)
        .and_then(|r| r.value32().and_then(|mut v| v.next()))
        .unwrap_or(0);
    let machine = property(
        conn,
        client,
        AtomEnum::WM_CLIENT_MACHINE,
        AtomEnum::STRING,
        64,
    )
    .map(|r| clean(&String::from_utf8_lossy(&r.value), 64))
    .unwrap_or_default();
    let app = if class.is_empty() {
        instance.clone()
    } else {
        class.clone()
    };
    Some(WinInfo {
        id: client,
        title: title_of(conn, at, client),
        app,
        size: [u32::from(g.width), u32::from(g.height)],
        fingerprint: format!("{instance}|{class}|{pid}|{machine}"),
    })
}

pub(crate) fn enumerate(conn: &RustConnection, at: &Atoms, root: Window) -> Vec<WinInfo> {
    let mut out: Vec<WinInfo> = Vec::new();
    for top in children(conn, root) {
        if !viewable(conn, top).unwrap_or(false) {
            continue;
        }
        let Some(client) = client_of(conn, at, top) else {
            continue;
        };
        if out.iter().any(|w| w.id == client) {
            continue;
        }
        if let Some(info) = describe(conn, at, client) {
            out.push(info);
        }
    }
    out
}
