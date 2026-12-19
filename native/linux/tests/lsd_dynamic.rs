//! Dynamic LS-D tests: they talk to a real X server, so they run only inside the outer bubblewrap
//! against a private Xvfb (see `scripts/lsd-dynamic.sh`). They are `#[ignore]`d, so a plain
//! `cargo test` never opens a display. The script runs them with `--ignored`. Outside that script
//! they fail with BLOCKED, never PASS, if the environment is missing.
//!
//! Every fixture is started with the private environment only, and `DISPLAY` is the validated
//! private display. Each test sorts its own windows and kills its own children.
#![cfg(target_os = "linux")]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, ConfigureWindowAux, ConnectionExt, ImageFormat, MapState, Window,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

const TIMEOUT: Duration = Duration::from_secs(20);
const SMALL: (u16, u16) = (320, 240);
/// Window C's position on the harness screen (1280x1024). Its frame is 4 px up and left of this.
const C_AT: (i16, i16) = (900, 300);
/// The `--big` window A is 1400 wide on a 1280-wide screen, and B (at x=900) sits on top of its rim.
/// The rim row that is read stops before B, at x=880, so only pixels the server really drew are read
/// (review 33 E1a). Off-screen and covered parts of A are not measured.
const BIG_RIM_READ_WIDTH: u16 = 880;

fn private_env() -> Vec<(&'static str, String)> {
    let need = |name: &str| -> String {
        std::env::var(name)
            .unwrap_or_else(|_| panic!("BLOCKED: {name} not set; run via scripts/lsd-dynamic.sh"))
    };
    let display = need("DISPLAY");
    assert_eq!(display, ":600", "BLOCKED: display must be the private :600");
    vec![
        ("DISPLAY", display),
        ("XAUTHORITY", need("XAUTHORITY")),
        ("HOME", need("HOME")),
        ("XDG_RUNTIME_DIR", need("XDG_RUNTIME_DIR")),
    ]
}

/// A fixture process whose stdout lines arrive on a channel.
struct Proc {
    child: Child,
    lines: Receiver<String>,
    seen: Vec<String>,
}

impl Proc {
    fn spawn(bin: &str, args: &[&str]) -> Self {
        let mut child = Command::new(bin)
            .args(args)
            .env_clear()
            .envs(private_env())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap_or_else(|e| panic!("spawn {bin}: {e}"));
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            lines: rx,
            seen: Vec::new(),
        }
    }

    /// Wait for the first line starting with `prefix`. Lines are kept, so later calls can read them.
    fn wait_for(&mut self, prefix: &str) -> String {
        self.wait_either(prefix, prefix)
    }

    /// Wait for the first line starting with `a` or `b`.
    fn wait_either(&mut self, a: &str, b: &str) -> String {
        if let Some(l) = self
            .seen
            .iter()
            .find(|l| l.starts_with(a) || l.starts_with(b))
        {
            return l.clone();
        }
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) => {
                    let hit = line.starts_with(a) || line.starts_with(b);
                    self.seen.push(line.clone());
                    if hit {
                        return line;
                    }
                }
                Err(_) => panic!(
                    "no line starting with {a:?} or {b:?} within {TIMEOUT:?}; saw {:?}",
                    self.seen
                ),
            }
        }
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn client() -> (RustConnection, Window) {
    let display = private_env().remove(0).1;
    let (conn, screen) = x11rb::connect(Some(&display)).expect("connect to the private display");
    let root = conn.setup().roots[screen].root;
    (conn, root)
}

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).expect("hex id")
}

fn title(conn: &RustConnection, win: Window) -> Vec<u8> {
    conn.get_property(false, win, AtomEnum::WM_NAME, AtomEnum::ANY, 0, 256)
        .unwrap()
        .reply()
        .unwrap()
        .value
}

fn map_state(conn: &RustConnection, win: Window) -> MapState {
    conn.get_window_attributes(win)
        .unwrap()
        .reply()
        .unwrap()
        .map_state
}

/// BGRX rectangle of `win`, relative to the window.
fn pixels(conn: &RustConnection, win: Window, x: i16, y: i16, w: u16, h: u16) -> Vec<[u8; 3]> {
    let reply = conn
        .get_image(ImageFormat::Z_PIXMAP, win, x, y, w, h, u32::MAX)
        .unwrap()
        .reply()
        .unwrap();
    reply
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| [p[2], p[1], p[0]])
        .collect()
}

/// True when the whole centre block of a window (200x200, centred) has exactly `rgb`.
fn centre_is(conn: &RustConnection, win: Window, w: u16, h: u16, rgb: [u8; 3]) -> bool {
    let side_w = 200.min(w);
    let side_h = 200.min(h);
    let (x, y) = (((w - side_w) / 2) as i16, ((h - side_h) / 2) as i16);
    pixels(conn, win, x, y, side_w, side_h)
        .iter()
        .all(|p| *p == rgb)
}

/// Eventually check a condition, for the WM tests (the WM acts asynchronously).
fn eventually(mut check: impl FnMut() -> bool, what: &str) {
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline {
        if check() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("condition not met in time: {what}");
}

fn bin(name: &str) -> String {
    match name {
        "x11" => env!("CARGO_BIN_EXE_monio-fixture-x11").into(),
        "other" => env!("CARGO_BIN_EXE_monio-fixture-x11-other").into(),
        "xid" => env!("CARGO_BIN_EXE_monio-fixture-xid-reuse").into(),
        "wm" => env!("CARGO_BIN_EXE_monio-fixture-wm").into(),
        other => panic!("unknown {other}"),
    }
}

fn ids_from_ready(line: &str) -> Vec<u32> {
    line.split_whitespace().skip(1).map(hex).collect()
}

#[test]
#[ignore = "needs the private Xvfb from scripts/lsd-dynamic.sh"]
fn ab_windows_are_titled_and_painted_before_ready() {
    let mut p = Proc::spawn(&bin("x11"), &[]);
    let ready = p.wait_for("READY ");
    let ids = ids_from_ready(&ready);
    assert_eq!(ids.len(), 2, "READY must carry A and B: {ready}");
    let (conn, _root) = client();
    let (a, b) = (ids[0], ids[1]);
    assert_eq!(title(&conn, a), b"Monio Fixture A");
    assert_eq!(title(&conn, b), b"Monio Fixture B");
    // Painted before READY: the centres are already red and blue, with no waiting.
    assert!(
        centre_is(&conn, a, SMALL.0, SMALL.1, [255, 0, 0]),
        "A centre must be red at READY"
    );
    assert!(
        centre_is(&conn, b, SMALL.0, SMALL.1, [0, 0, 255]),
        "B centre must be blue at READY"
    );
    // The rim is grey, so a sample there can never pass for a centre.
    assert_eq!(pixels(&conn, a, 0, 0, 1, 1)[0], [128, 128, 128]);
    assert_eq!(map_state(&conn, a), MapState::VIEWABLE);
    assert_eq!(map_state(&conn, b), MapState::VIEWABLE);
}

#[test]
#[ignore = "needs the private Xvfb from scripts/lsd-dynamic.sh"]
fn big_frame_has_a_noisy_rim_and_a_solid_red_centre() {
    let mut p = Proc::spawn(&bin("x11"), &["--big"]);
    let ids = ids_from_ready(&p.wait_for("READY "));
    let (conn, _root) = client();
    let a = ids[0];
    let rim = pixels(&conn, a, 0, 0, BIG_RIM_READ_WIDTH, 1);
    let distinct: std::collections::HashSet<[u8; 3]> = rim.into_iter().collect();
    assert!(
        distinct.len() > 100,
        "rim must be noise, got {} colours",
        distinct.len()
    );
    assert!(
        centre_is(&conn, a, 1400, 1056, [255, 0, 0]),
        "centre must be solid red"
    );
}

#[test]
#[ignore = "needs the private Xvfb from scripts/lsd-dynamic.sh"]
fn executable_c_is_a_separate_process_with_its_own_green_window() {
    let mut a = Proc::spawn(&bin("x11"), &[]);
    let ids_a = ids_from_ready(&a.wait_for("READY "));
    let mut c = Proc::spawn(&bin("other"), &[]);
    let ids_c = ids_from_ready(&c.wait_for("READY "));
    assert_ne!(a.child.id(), c.child.id(), "C must be its own process");
    let (conn, _root) = client();
    assert_eq!(title(&conn, ids_c[0]), b"Monio Fixture C");
    assert!(
        centre_is(&conn, ids_c[0], SMALL.0, SMALL.1, [0, 255, 0]),
        "C must be green"
    );
    assert!(!ids_a.contains(&ids_c[0]));
}

#[test]
#[ignore = "needs the private Xvfb from scripts/lsd-dynamic.sh"]
fn xid_reuse_across_a_reconnect_is_real_or_blocked() {
    let mut p = Proc::spawn(&bin("xid"), &[]);
    let line = p.wait_either("XID ", "BLOCKED");
    assert!(
        !line.starts_with("BLOCKED"),
        "BLOCKED: {line} (no XID reuse observed; never PASS)"
    );
    // Format: XID first=0x.. second=0x.. reused=true|false tries=N
    let field = |name: &str| -> String {
        line.split_whitespace()
            .find_map(|w| w.strip_prefix(&format!("{name}=")).map(str::to_string))
            .unwrap_or_else(|| panic!("no {name} in {line}"))
    };
    let first = hex(&field("first"));
    let second = hex(&field("second"));
    let reused: bool = field("reused").parse().unwrap();
    assert_eq!(
        reused,
        second == first,
        "reused must match the real XIDs: {line}"
    );
    assert!(reused, "BLOCKED: no XID reuse observed ({line})");
    let ready = p.wait_for("READY ");
    assert_eq!(hex(ready.split_whitespace().nth(1).unwrap()), second);
}

/// Start a WM, then a client, and wait until the client is managed (reparented).
fn with_wm_and_client(mode: &str, test: impl FnOnce(&RustConnection, Window, Window, &mut Proc)) {
    let mut wm = Proc::spawn(&bin("wm"), &[mode]);
    wm.wait_for("WM READY ");
    let mut c = Proc::spawn(&bin("other"), &[]);
    let client_id = ids_from_ready(&c.wait_for("READY "))[0];
    let (conn, root) = client();
    eventually(
        || {
            let tree = conn.query_tree(client_id).unwrap().reply().unwrap();
            tree.parent != root
        },
        "client reparented into a frame",
    );
    test(&conn, root, client_id, &mut wm);
}

fn frame_of(conn: &RustConnection, client: Window) -> Window {
    conn.query_tree(client).unwrap().reply().unwrap().parent
}

fn root_position(conn: &RustConnection, root: Window, win: Window) -> (i16, i16) {
    let r = conn
        .translate_coordinates(win, root, 0, 0)
        .unwrap()
        .reply()
        .unwrap();
    (r.dst_x, r.dst_y)
}

#[test]
#[ignore = "needs the private Xvfb from scripts/lsd-dynamic.sh"]
fn plain_wm_keeps_positions_resizes_moves_and_remaps() {
    with_wm_and_client("--plain", |conn, root, client, _wm| {
        let frame = frame_of(conn, client);
        // Frame at the client's original root position minus the 4-pixel border.
        let start = root_position(conn, root, frame);
        let (frame_x, frame_y) = (C_AT.0 - 4, C_AT.1 - 4);
        assert_eq!(
            start,
            (frame_x, frame_y),
            "frame keeps the client's position"
        );
        assert_eq!(root_position(conn, root, client), (C_AT.0, C_AT.1));

        // Resize (size only): the frame must stay where it was (review 31 D4).
        conn.configure_window(client, &ConfigureWindowAux::new().width(400).height(300))
            .unwrap();
        conn.flush().unwrap();
        eventually(
            || conn.get_geometry(frame).unwrap().reply().unwrap().width == 408,
            "frame resized to the client size plus border",
        );
        assert_eq!(
            root_position(conn, root, frame),
            start,
            "resize must not move the frame"
        );

        // Move: the frame moves, the client stays at (4, 4) inside it.
        conn.configure_window(client, &ConfigureWindowAux::new().x(600).y(500))
            .unwrap();
        conn.flush().unwrap();
        eventually(
            || root_position(conn, root, frame) == (600, 500),
            "frame moved",
        );
        let inner = conn
            .translate_coordinates(client, frame, 0, 0)
            .unwrap()
            .reply()
            .unwrap();
        assert_eq!(
            (inner.dst_x, inner.dst_y),
            (4, 4),
            "client stays at the border offset"
        );

        // Unmap then map: the frame must come back viewable (review 31 D4).
        conn.unmap_window(client).unwrap();
        conn.flush().unwrap();
        eventually(
            || map_state(conn, frame) != MapState::VIEWABLE,
            "frame unmapped",
        );
        conn.map_window(client).unwrap();
        conn.flush().unwrap();
        eventually(
            || map_state(conn, frame) == MapState::VIEWABLE,
            "frame viewable after remap",
        );
        assert_eq!(map_state(conn, client), MapState::VIEWABLE);
        assert!(
            centre_is(conn, client, 400, 300, [0, 255, 0])
                || pixels(conn, client, 150, 100, 1, 1)[0] == [0, 255, 0],
            "client content survives the remap"
        );

        // Plain mode publishes WM_STATE and no EWMH client list.
        let state = conn
            .get_property(
                false,
                client,
                conn_atom(conn, b"WM_STATE"),
                conn_atom(conn, b"WM_STATE"),
                0,
                2,
            )
            .unwrap()
            .reply()
            .unwrap();
        assert_eq!(state.value32().unwrap().next(), Some(1), "WM_STATE Normal");
        let list = conn
            .get_property(
                false,
                root,
                conn_atom(conn, b"_NET_CLIENT_LIST"),
                AtomEnum::WINDOW,
                0,
                64,
            )
            .unwrap()
            .reply()
            .unwrap();
        assert!(
            list.value.is_empty(),
            "plain mode must not publish _NET_CLIENT_LIST"
        );
    });
}

fn conn_atom(conn: &RustConnection, name: &[u8]) -> u32 {
    conn.intern_atom(false, name).unwrap().reply().unwrap().atom
}

#[test]
#[ignore = "needs the private Xvfb from scripts/lsd-dynamic.sh"]
fn ewmh_wm_publishes_check_window_and_client_list() {
    with_wm_and_client("--ewmh", |conn, root, client, _wm| {
        let check = conn
            .get_property(
                false,
                root,
                conn_atom(conn, b"_NET_SUPPORTING_WM_CHECK"),
                AtomEnum::WINDOW,
                0,
                1,
            )
            .unwrap()
            .reply()
            .unwrap();
        assert!(
            check.value32().unwrap().next().is_some(),
            "check window set on root"
        );
        let list = conn
            .get_property(
                false,
                root,
                conn_atom(conn, b"_NET_CLIENT_LIST"),
                AtomEnum::WINDOW,
                0,
                64,
            )
            .unwrap()
            .reply()
            .unwrap();
        assert!(
            list.value32().unwrap().any(|w| w == client),
            "client listed in _NET_CLIENT_LIST"
        );
    });
}

#[test]
#[ignore = "needs the private Xvfb from scripts/lsd-dynamic.sh"]
fn setting_the_unmanage_hook_releases_the_client_to_the_root() {
    with_wm_and_client("--plain", |conn, root, client, _wm| {
        conn.change_property8(
            x11rb::protocol::xproto::PropMode::REPLACE,
            client,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            b"monio-unmanage",
        )
        .unwrap();
        conn.flush().unwrap();
        eventually(
            || conn.query_tree(client).unwrap().reply().unwrap().parent == root,
            "client back on the root",
        );
        assert_eq!(map_state(conn, client), MapState::VIEWABLE);
    });
}

#[test]
#[ignore = "needs the private Xvfb from scripts/lsd-dynamic.sh"]
fn released_xid_that_is_destroyed_is_managed_again() {
    // review 33 E2: release C, destroy it, start a new C with the same XID. The new window must be
    // framed again. A WM that keeps the old XID on its released list maps it bare and fails here.
    let mut wm = Proc::spawn(&bin("wm"), &["--plain"]);
    wm.wait_for("WM READY ");
    let (conn, root) = client();
    let mut first_proc = Proc::spawn(&bin("other"), &[]);
    let first = ids_from_ready(&first_proc.wait_for("READY "))[0];
    eventually(
        || conn.query_tree(first).unwrap().reply().unwrap().parent != root,
        "first C framed",
    );

    conn.change_property8(
        x11rb::protocol::xproto::PropMode::REPLACE,
        first,
        AtomEnum::WM_NAME,
        AtomEnum::STRING,
        b"monio-unmanage",
    )
    .unwrap();
    conn.flush().unwrap();
    eventually(
        || conn.query_tree(first).unwrap().reply().unwrap().parent == root,
        "first C released",
    );

    drop(first_proc);
    eventually(
        || conn.get_window_attributes(first).unwrap().reply().is_err(),
        "first C destroyed",
    );

    let mut second_proc = Proc::spawn(&bin("other"), &[]);
    let second = ids_from_ready(&second_proc.wait_for("READY "))[0];
    assert_eq!(
        second, first,
        "BLOCKED: no XID reuse of C, so the sequence cannot be tested"
    );
    eventually(
        || conn.query_tree(second).unwrap().reply().unwrap().parent != root,
        "same-XID C framed again after destroy",
    );
}
