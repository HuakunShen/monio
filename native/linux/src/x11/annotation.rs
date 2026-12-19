//! Linux X11 click-through screen annotation overlay provider (A0-A2, group `annotation`).
//!
//! Runs a dedicated X11 overlay thread that creates an `override_redirect` undecorated overlay
//! window covering the root screen:
//! - Prefers a 32-bit TrueColor ARGB visual when a compositing manager (`_NET_WM_CM_S<n>`) is
//!   active, with automatic fallback to the root visual + `ShapeBounding` on non-composited X11
//!   and Xvfb.
//! - Applies an empty `XFixes` region to `ShapeInput` (`XFixesSetWindowShapeRegion`) so all
//!   pointer/mouse events pass straight through to underlying windows without ever taking focus.
//! - Renders `rectangle`, `ellipse`, `line`, `underline`, `arrow`, `freehand`, and `laser`
//!   marks, enforces per-session isolation, prunes expired TTL timers automatically, unmaps when
//!   idle, and cleans up all X11 resources on `session_ended` / `shutdown` / `Drop`.

// RpcError is intentionally a rich, flat struct; error paths are cold.
#![allow(clippy::result_large_err)]

use super::Refusal;
use super::session;
use monio_native_core::annotation::{
    AnnotationAnchor, AnnotationDrawCommand, AnnotationGeometry, AnnotationProvider,
    AnnotationReceipt, AnnotationShapeKind, MAX_LASER_HZ,
};
use monio_native_core::error::{ErrorCode, RpcError};
use std::collections::HashMap;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::Event;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xfixes::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    self, AtomEnum, ChangeWindowAttributesAux, ClipOrdering, ColormapAlloc, ConfigureWindowAux,
    ConnectionExt as _, CreateGCAux, CreateWindowAux, EventMask, Gcontext, ImageFormat, PropMode,
    Rectangle, StackMode, VisualClass, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;

const SHAPE_RECT_CHUNK: usize = 2000;

struct ActiveMark {
    cmd: AnnotationDrawCommand,
    expires_at: Option<Instant>,
    updated_at: Instant,
}

type MarkKey = (String, String, String);

enum OverlayCmd {
    CheckReady(mpsc::SyncSender<Result<(), RpcError>>),
    Draw {
        cmd: AnnotationDrawCommand,
        reply: mpsc::SyncSender<Result<AnnotationReceipt, RpcError>>,
    },
    Update {
        cmd: AnnotationDrawCommand,
        reply: mpsc::SyncSender<Result<AnnotationReceipt, RpcError>>,
    },
    Remove {
        session_id: String,
        layer_id: String,
        annotation_id: String,
        reply: mpsc::SyncSender<Result<bool, RpcError>>,
    },
    Clear {
        session_id: String,
        layer_id: Option<String>,
        reply: mpsc::SyncSender<Result<usize, RpcError>>,
    },
    SessionEnded {
        session_id: String,
    },
    ActiveCount {
        reply: mpsc::SyncSender<usize>,
    },
    Shutdown {
        reply: mpsc::SyncSender<()>,
    },
}

struct WakePipe {
    read_fd: OwnedFd,
    write_fd: OwnedFd,
}

impl WakePipe {
    fn new() -> Result<Self, String> {
        let mut fds = [-1i32; 2];
        // SAFETY: `fds` is a valid 2-element array; both fds are wrapped in `OwnedFd` on success.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(format!("pipe failed: {}", std::io::Error::last_os_error()));
        }
        let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        for fd in [read_fd.as_raw_fd(), write_fd.as_raw_fd()] {
            // SAFETY: valid owned pipe fd.
            unsafe {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                let flags = libc::fcntl(fd, libc::F_GETFL);
                if flags >= 0 {
                    libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
                }
            }
        }
        Ok(Self { read_fd, write_fd })
    }
}

fn wake_write(fd: &OwnedFd) {
    let byte = [1u8; 1];
    // SAFETY: non-blocking write of 1 byte to a valid pipe fd; EAGAIN simply means already woken.
    let _ = unsafe { libc::write(fd.as_raw_fd(), byte.as_ptr().cast(), 1) };
}

fn wake_drain(fd: &OwnedFd) {
    let mut buf = [0u8; 64];
    loop {
        // SAFETY: non-blocking read from valid pipe fd into stack buffer.
        let n = unsafe { libc::read(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            break;
        }
    }
}

struct WorkerHandle {
    tx: mpsc::Sender<OverlayCmd>,
    wake_tx: OwnedFd,
    join: Option<std::thread::JoinHandle<()>>,
}

pub struct X11AnnotationProvider {
    display: String,
    worker: Mutex<Option<WorkerHandle>>,
    overlay_window: Arc<AtomicU32>,
    using_argb: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
}

impl X11AnnotationProvider {
    /// Verify the session is plain X11 (explicitly refusing Wayland/XWayland) and verify XFixes
    /// and Shape extensions are present. The overlay thread and X11 window are created lazily on
    /// the first draw so an idle host holds no extra X11 connections or windows.
    pub fn connect(display: Option<String>) -> Result<Self, Refusal> {
        let display = match display {
            Some(d) => d,
            None => std::env::var("DISPLAY")
                .ok()
                .filter(|d| !d.is_empty())
                .ok_or(Refusal::NoDisplay)?,
        };
        session::admit_plain_x11(&display, false, false)?;
        // Verify XFixes >= 2.0 and Shape on a short-lived preflight connection.
        let (conn, _screen) =
            x11rb::connect(Some(&display)).map_err(|e| Refusal::ConnectFailed(e.to_string()))?;
        xfixes::query_version(&conn, 2, 0)
            .map_err(|e| Refusal::ConnectFailed(format!("XFixes query failed: {e}")))?
            .reply()
            .map_err(|e| Refusal::NotPlainX11(format!("XFixes extension unavailable: {e}")))?;
        shape::query_version(&conn)
            .map_err(|e| Refusal::ConnectFailed(format!("Shape query failed: {e}")))?
            .reply()
            .map_err(|e| Refusal::NotPlainX11(format!("Shape extension unavailable: {e}")))?;
        drop(conn);

        Ok(Self {
            display,
            worker: Mutex::new(None),
            overlay_window: Arc::new(AtomicU32::new(0)),
            using_argb: Arc::new(AtomicBool::new(false)),
            alive: Arc::new(AtomicBool::new(false)),
        })
    }

    fn spawn_worker(&self) -> Result<WorkerHandle, Refusal> {
        let WakePipe { read_fd, write_fd } = WakePipe::new().map_err(Refusal::ConnectFailed)?;
        let (tx, rx) = mpsc::channel::<OverlayCmd>();
        let (init_tx, init_rx) = mpsc::sync_channel::<Result<(u32, bool), Refusal>>(1);

        let disp_clone = self.display.clone();
        let ow_clone = self.overlay_window.clone();
        let argb_clone = self.using_argb.clone();
        let alive_clone = self.alive.clone();

        let join = std::thread::Builder::new()
            .name("monio-x11-annotation".into())
            .spawn(move || match OverlayRuntime::new(&disp_clone, read_fd) {
                Ok(mut rt) => {
                    ow_clone.store(rt.win, Ordering::SeqCst);
                    argb_clone.store(rt.use_argb, Ordering::SeqCst);
                    alive_clone.store(true, Ordering::SeqCst);
                    let _ = init_tx.send(Ok((rt.win, rt.use_argb)));
                    rt.run(rx);
                    alive_clone.store(false, Ordering::SeqCst);
                    ow_clone.store(0, Ordering::SeqCst);
                }
                Err(r) => {
                    let _ = init_tx.send(Err(r));
                }
            })
            .map_err(|e| Refusal::ConnectFailed(format!("cannot spawn annotation thread: {e}")))?;

        match init_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok((_win, _argb))) => Ok(WorkerHandle {
                tx,
                wake_tx: write_fd,
                join: Some(join),
            }),
            Ok(Err(r)) => {
                let _ = join.join();
                Err(r)
            }
            Err(_) => Err(Refusal::ConnectFailed(
                "timed out starting X11 annotation overlay thread".into(),
            )),
        }
    }

    pub fn display(&self) -> &str {
        &self.display
    }

    /// X11 window ID of the click-through overlay window (non-zero while active).
    pub fn overlay_window_id(&self) -> Option<u32> {
        let id = self.overlay_window.load(Ordering::SeqCst);
        (id != 0).then_some(id)
    }

    /// Whether a composited 32-bit ARGB TrueColor visual is active (vs root visual + ShapeBounding).
    pub fn is_using_argb_visual(&self) -> bool {
        self.using_argb.load(Ordering::SeqCst)
    }

    /// Number of currently live, non-expired annotation marks on the overlay thread.
    pub fn active_count(&self) -> usize {
        let guard = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        let Some(w) = guard.as_ref() else {
            return 0;
        };
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if w.tx
            .send(OverlayCmd::ActiveCount { reply: reply_tx })
            .is_err()
        {
            return 0;
        }
        wake_write(&w.wake_tx);
        reply_rx.recv_timeout(Duration::from_secs(2)).unwrap_or(0)
    }

    fn send_cmd<R>(
        &self,
        stage: &'static str,
        spawn_if_idle: bool,
        build: impl FnOnce(mpsc::SyncSender<Result<R, RpcError>>) -> OverlayCmd,
    ) -> Result<Option<R>, RpcError> {
        let mut guard = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            if !spawn_if_idle {
                return Ok(None);
            }
            let handle = self.spawn_worker().map_err(|e| {
                RpcError::new(
                    ErrorCode::Unsupported,
                    stage,
                    format!("failed to start X11 annotation overlay: {e}"),
                )
                .reason("backendUnavailable")
            })?;
            *guard = Some(handle);
        }
        let w = guard.as_ref().expect("worker present");
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if w.tx.send(build(reply_tx)).is_err() {
            *guard = None;
            return Err(RpcError::new(
                ErrorCode::Unsupported,
                stage,
                "X11 annotation overlay thread exited",
            )
            .reason("backendUnavailable"));
        }
        wake_write(&w.wake_tx);
        let res = reply_rx.recv_timeout(Duration::from_secs(3)).map_err(|_| {
            RpcError::new(
                ErrorCode::Internal,
                stage,
                "timed out waiting for X11 annotation overlay",
            )
            .reason("backendUnavailable")
        })?;
        res.map(Some)
    }
}

impl Drop for X11AnnotationProvider {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl AnnotationProvider for X11AnnotationProvider {
    fn name(&self) -> &'static str {
        "x11-overlay"
    }

    fn is_simulated(&self) -> bool {
        false
    }

    fn check_ready(&self) -> Result<(), RpcError> {
        if self.alive.load(Ordering::SeqCst) {
            let _ = self.send_cmd("annotation", false, OverlayCmd::CheckReady)?;
            return Ok(());
        }
        // Lightweight preflight without eagerly creating an overlay window.
        let (conn, _) = x11rb::connect(Some(&self.display)).map_err(|e| {
            RpcError::new(
                ErrorCode::Unsupported,
                "annotation",
                format!("X11 display unreachable: {e}"),
            )
            .reason("backendUnavailable")
        })?;
        conn.get_input_focus()
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|_| ())
            .ok_or_else(|| {
                RpcError::new(
                    ErrorCode::Unsupported,
                    "annotation",
                    "X11 server did not respond",
                )
                .reason("backendUnavailable")
            })
    }

    fn draw(&self, cmd: &AnnotationDrawCommand) -> Result<AnnotationReceipt, RpcError> {
        let c = cmd.clone();
        Ok(self
            .send_cmd("annotation.draw", true, |reply| OverlayCmd::Draw {
                cmd: c,
                reply,
            })?
            .expect("spawn_if_idle is true"))
    }

    fn update(&self, cmd: &AnnotationDrawCommand) -> Result<AnnotationReceipt, RpcError> {
        let c = cmd.clone();
        Ok(self
            .send_cmd("annotation.update", true, |reply| OverlayCmd::Update {
                cmd: c,
                reply,
            })?
            .expect("spawn_if_idle is true"))
    }

    fn remove(
        &self,
        session_id: &str,
        layer_id: &str,
        annotation_id: &str,
    ) -> Result<bool, RpcError> {
        let (s, l, a) = (
            session_id.to_string(),
            layer_id.to_string(),
            annotation_id.to_string(),
        );
        Ok(self
            .send_cmd("annotation.remove", false, |reply| OverlayCmd::Remove {
                session_id: s,
                layer_id: l,
                annotation_id: a,
                reply,
            })?
            .unwrap_or(false))
    }

    fn clear(&self, session_id: &str, layer_id: Option<&str>) -> Result<usize, RpcError> {
        let s = session_id.to_string();
        let l = layer_id.map(str::to_string);
        Ok(self
            .send_cmd("annotation.clear", false, |reply| OverlayCmd::Clear {
                session_id: s,
                layer_id: l,
                reply,
            })?
            .unwrap_or(0))
    }

    fn session_ended(&self, session_id: &str) {
        let guard = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(w) = guard.as_ref()
            && w.tx
                .send(OverlayCmd::SessionEnded {
                    session_id: session_id.to_string(),
                })
                .is_ok()
        {
            wake_write(&w.wake_tx);
        }
    }

    fn shutdown(&self) {
        let taken = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut w) = taken {
            let (reply_tx, reply_rx) = mpsc::sync_channel(1);
            if w.tx.send(OverlayCmd::Shutdown { reply: reply_tx }).is_ok() {
                wake_write(&w.wake_tx);
                let _ = reply_rx.recv_timeout(Duration::from_secs(2));
            }
            if let Some(j) = w.join.take() {
                let _ = j.join();
            }
        }
    }
}

struct OverlayRuntime {
    conn: RustConnection,
    screen: usize,
    root: Window,
    win: Window,
    gc: Gcontext,
    colormap: Option<u32>,
    depth: u8,
    use_argb: bool,
    width: u16,
    height: u16,
    mapped: bool,
    wake_rx: OwnedFd,
    marks: HashMap<MarkKey, ActiveMark>,
    canvas: Vec<u8>,
}

impl OverlayRuntime {
    fn new(display: &str, wake_rx: OwnedFd) -> Result<Self, Refusal> {
        let (conn, screen) =
            x11rb::connect(Some(display)).map_err(|e| Refusal::ConnectFailed(e.to_string()))?;

        // Require XFixes >= 2.0 (Region + SetWindowShapeRegion) and Shape extension.
        xfixes::query_version(&conn, 2, 0)
            .map_err(|e| Refusal::ConnectFailed(format!("XFixes query failed: {e}")))?
            .reply()
            .map_err(|e| Refusal::NotPlainX11(format!("XFixes extension unavailable: {e}")))?;
        shape::query_version(&conn)
            .map_err(|e| Refusal::ConnectFailed(format!("Shape query failed: {e}")))?
            .reply()
            .map_err(|e| Refusal::NotPlainX11(format!("Shape extension unavailable: {e}")))?;

        let root_screen = conn
            .setup()
            .roots
            .get(screen)
            .ok_or_else(|| Refusal::ConnectFailed("invalid X11 screen index".into()))?;
        let root = root_screen.root;
        let geom = conn
            .get_geometry(root)
            .map_err(|e| Refusal::ConnectFailed(e.to_string()))?
            .reply()
            .map_err(|e| Refusal::ConnectFailed(e.to_string()))?;
        let (width, height) = (geom.width.max(1), geom.height.max(1));

        // Prefer 32-bit TrueColor ARGB visual when a compositing manager is active; otherwise
        // cleanly fall back to root visual + ShapeBounding (e.g., Xvfb / non-composited X11).
        let compositor_active = is_compositor_active(&conn, screen);
        let argb_visual = if compositor_active {
            find_argb32_visual(conn.setup(), screen)
        } else {
            None
        };

        let (depth, visual, colormap, use_argb) = if let Some(vid) = argb_visual {
            let cmap = conn
                .generate_id()
                .map_err(|e| Refusal::ConnectFailed(e.to_string()))?;
            conn.create_colormap(ColormapAlloc::NONE, cmap, root, vid)
                .map_err(|e| Refusal::ConnectFailed(e.to_string()))?
                .check()
                .map_err(|e| Refusal::ConnectFailed(e.to_string()))?;
            (32u8, vid, Some(cmap), true)
        } else {
            (root_screen.root_depth, root_screen.root_visual, None, false)
        };

        let win = conn
            .generate_id()
            .map_err(|e| Refusal::ConnectFailed(e.to_string()))?;
        let mut aux = CreateWindowAux::new()
            .background_pixel(0)
            .border_pixel(0)
            .override_redirect(1)
            .event_mask(EventMask::EXPOSURE);
        if let Some(cmap) = colormap {
            aux = aux.colormap(cmap);
        }
        conn.create_window(
            depth,
            win,
            root,
            0,
            0,
            width,
            height,
            0,
            WindowClass::INPUT_OUTPUT,
            visual,
            &aux,
        )
        .map_err(|e| Refusal::ConnectFailed(e.to_string()))?
        .check()
        .map_err(|e| Refusal::ConnectFailed(format!("create overlay window failed: {e}")))?;

        // Set EWMH overlay hints (best effort; harmless on WM-less Xvfb).
        apply_ewmh_hints(&conn, win);

        // Apply empty ShapeInput via XFixes so all pointer/click events pass straight through.
        apply_empty_input_shape(&conn, win).map_err(|e| {
            Refusal::ConnectFailed(format!("failed to set click-through shape: {e}"))
        })?;

        let gc = conn
            .generate_id()
            .map_err(|e| Refusal::ConnectFailed(e.to_string()))?;
        conn.create_gc(gc, win, &CreateGCAux::new().graphics_exposures(0))
            .map_err(|e| Refusal::ConnectFailed(e.to_string()))?
            .check()
            .map_err(|e| Refusal::ConnectFailed(format!("create GC failed: {e}")))?;
        conn.flush()
            .map_err(|e| Refusal::ConnectFailed(e.to_string()))?;

        Ok(Self {
            conn,
            screen,
            root,
            win,
            gc,
            colormap,
            depth,
            use_argb,
            width,
            height,
            mapped: false,
            wake_rx,
            marks: HashMap::new(),
            canvas: Vec::new(),
        })
    }

    fn run(&mut self, rx: mpsc::Receiver<OverlayCmd>) {
        let mut running = true;
        while running {
            let mut need_redraw = false;

            // 1. Drain all queued commands.
            while let Ok(cmd) = rx.try_recv() {
                match cmd {
                    OverlayCmd::CheckReady(reply) => {
                        let res = self
                            .conn
                            .get_input_focus()
                            .ok()
                            .and_then(|c| c.reply().ok())
                            .map(|_| ())
                            .ok_or_else(|| {
                                RpcError::new(
                                    ErrorCode::Unsupported,
                                    "annotation",
                                    "X11 overlay connection lost",
                                )
                                .reason("backendUnavailable")
                            });
                        let _ = reply.send(res);
                    }
                    OverlayCmd::Draw { cmd, reply } => {
                        let now = Instant::now();
                        self.prune_expired(now);
                        let key = (
                            cmd.session_id.clone(),
                            cmd.layer_id.clone(),
                            cmd.annotation_id.clone(),
                        );
                        let expires_at = cmd.ttl_ms.map(|ms| now + Duration::from_millis(ms));
                        let receipt = AnnotationReceipt {
                            annotation_id: cmd.annotation_id.clone(),
                            layer_id: cmd.layer_id.clone(),
                            revision: cmd.revision,
                            expires_at_ms: cmd.ttl_ms,
                            delivery_state: "rendered".into(),
                            provider: "x11-overlay".into(),
                            simulated: false,
                        };
                        self.marks.insert(
                            key,
                            ActiveMark {
                                cmd,
                                expires_at,
                                updated_at: now,
                            },
                        );
                        let res = self.redraw().map(|()| receipt);
                        let _ = reply.send(res);
                    }
                    OverlayCmd::Update { cmd, reply } => {
                        let now = Instant::now();
                        self.prune_expired(now);
                        let key = (
                            cmd.session_id.clone(),
                            cmd.layer_id.clone(),
                            cmd.annotation_id.clone(),
                        );
                        let mut err = None;
                        if let Some(prev) = self.marks.get(&key) {
                            if prev.cmd.revision >= cmd.revision {
                                err = Some(
                                    RpcError::new(
                                        ErrorCode::Conflict,
                                        "annotation.update",
                                        "stale annotation revision",
                                    )
                                    .reason("staleRevision"),
                                );
                            } else if cmd.shape == AnnotationShapeKind::Laser {
                                let min_dt = Duration::from_micros(1_000_000 / MAX_LASER_HZ);
                                if now.saturating_duration_since(prev.updated_at) < min_dt {
                                    err = Some(RpcError::new(
                                        ErrorCode::ResourceLimit,
                                        "annotation.pointer",
                                        format!("laser update rate exceeds {MAX_LASER_HZ} Hz"),
                                    ));
                                }
                            }
                        }
                        if let Some(e) = err {
                            let _ = reply.send(Err(e));
                            continue;
                        }
                        let expires_at = cmd.ttl_ms.map(|ms| now + Duration::from_millis(ms));
                        let receipt = AnnotationReceipt {
                            annotation_id: cmd.annotation_id.clone(),
                            layer_id: cmd.layer_id.clone(),
                            revision: cmd.revision,
                            expires_at_ms: cmd.ttl_ms,
                            delivery_state: "rendered".into(),
                            provider: "x11-overlay".into(),
                            simulated: false,
                        };
                        self.marks.insert(
                            key,
                            ActiveMark {
                                cmd,
                                expires_at,
                                updated_at: now,
                            },
                        );
                        let res = self.redraw().map(|()| receipt);
                        let _ = reply.send(res);
                    }
                    OverlayCmd::Remove {
                        session_id,
                        layer_id,
                        annotation_id,
                        reply,
                    } => {
                        let now = Instant::now();
                        let pruned = self.prune_expired(now);
                        let removed = self
                            .marks
                            .remove(&(session_id, layer_id, annotation_id))
                            .is_some();
                        let res = if removed || pruned {
                            self.redraw().map(|()| removed)
                        } else {
                            Ok(false)
                        };
                        let _ = reply.send(res);
                    }
                    OverlayCmd::Clear {
                        session_id,
                        layer_id,
                        reply,
                    } => {
                        let now = Instant::now();
                        let pruned = self.prune_expired(now);
                        let before = self.marks.len();
                        self.marks.retain(|(s, l, _), _| {
                            !(s == &session_id && layer_id.as_deref().is_none_or(|t| l == t))
                        });
                        let cleared = before - self.marks.len();
                        let res = if cleared > 0 || pruned {
                            self.redraw().map(|()| cleared)
                        } else {
                            Ok(0)
                        };
                        let _ = reply.send(res);
                    }
                    OverlayCmd::SessionEnded { session_id } => {
                        let before = self.marks.len();
                        self.marks.retain(|(s, _, _), _| s != &session_id);
                        if self.marks.len() != before {
                            need_redraw = true;
                        }
                    }
                    OverlayCmd::ActiveCount { reply } => {
                        if self.prune_expired(Instant::now()) {
                            need_redraw = true;
                        }
                        let _ = reply.send(self.marks.len());
                    }
                    OverlayCmd::Shutdown { reply } => {
                        self.marks.clear();
                        self.cleanup();
                        let _ = reply.send(());
                        running = false;
                        break;
                    }
                }
            }
            if !running {
                break;
            }

            // 2. Drain X11 events (Expose triggers repaint).
            loop {
                match self.conn.poll_for_event() {
                    Ok(Some(Event::Expose(_))) => {
                        if !self.marks.is_empty() {
                            need_redraw = true;
                        }
                    }
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(_) => {
                        running = false;
                        break;
                    }
                }
            }
            if !running {
                break;
            }

            // 3. Prune expired TTL timers.
            let now = Instant::now();
            if self.prune_expired(now) {
                need_redraw = true;
            }
            if need_redraw {
                let _ = self.redraw();
            }

            // 4. Wait until next wake command, X11 event, or earliest TTL deadline.
            let timeout_ms = match self.next_expiry() {
                Some(deadline) => {
                    let rem = deadline.saturating_duration_since(Instant::now());
                    if rem.is_zero() {
                        continue;
                    }
                    rem.as_millis().clamp(1, 250) as libc::c_int
                }
                None => 250,
            };
            let mut pfds = [
                libc::pollfd {
                    fd: self.conn.stream().as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: self.wake_rx.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            // SAFETY: 2 valid pollfds on the stack.
            unsafe { libc::poll(pfds.as_mut_ptr(), 2, timeout_ms) };
            if pfds[1].revents & libc::POLLIN != 0 {
                wake_drain(&self.wake_rx);
            }
        }
        self.cleanup();
    }

    fn prune_expired(&mut self, now: Instant) -> bool {
        let before = self.marks.len();
        self.marks
            .retain(|_, m| m.expires_at.is_none_or(|t| t > now));
        self.marks.len() != before
    }

    fn next_expiry(&self) -> Option<Instant> {
        self.marks.values().filter_map(|m| m.expires_at).min()
    }

    fn resolve_target_rect(&self, anchor: Option<&AnnotationAnchor>) -> [f64; 4] {
        #[cfg(feature = "display")]
        if let Some(AnnotationAnchor::Display { display_id }) = anchor {
            let displays = super::display::enumerate_displays(&self.conn, self.screen);
            if let Some(d) = displays.into_iter().find(|d| d.id == *display_id) {
                return d.frame;
            }
        }
        let _ = anchor;
        [0.0, 0.0, f64::from(self.width), f64::from(self.height)]
    }

    fn redraw(&mut self) -> Result<(), RpcError> {
        let xerr = |e: &dyn std::fmt::Display| {
            RpcError::new(
                ErrorCode::Internal,
                "annotation",
                format!("X11 overlay render failed: {e}"),
            )
            .reason("backendUnavailable")
        };

        if self.marks.is_empty() {
            if self.mapped {
                let _ = self.conn.unmap_window(self.win);
                let _ = self.conn.flush();
                self.mapped = false;
            }
            self.canvas.clear();
            self.canvas.shrink_to_fit();
            return Ok(());
        }

        // Refresh root geometry in case screen resized.
        if let Ok(Ok(g)) = self.conn.get_geometry(self.root).map(|c| c.reply()) {
            let (rw, rh) = (g.width.max(1), g.height.max(1));
            if (rw, rh) != (self.width, self.height) {
                self.width = rw;
                self.height = rh;
                let _ = self.conn.configure_window(
                    self.win,
                    &ConfigureWindowAux::new()
                        .width(u32::from(rw))
                        .height(u32::from(rh)),
                );
            }
        }

        let (w, h) = (usize::from(self.width), usize::from(self.height));
        let needed = w * h * 4;
        self.canvas.resize(needed, 0);
        self.canvas.fill(0);

        // Deterministic z-order: sort by (session_id, layer_id, annotation_id).
        let mut ordered: Vec<(&MarkKey, &ActiveMark)> = self.marks.iter().collect();
        ordered.sort_by_key(|(ka, _)| *ka);
        let rects_for_marks: Vec<[f64; 4]> = ordered
            .iter()
            .map(|(_, m)| self.resolve_target_rect(m.cmd.anchor.as_ref()))
            .collect();
        for ((_, mark), target_rect) in ordered.into_iter().zip(rects_for_marks) {
            rasterize_command(&mut self.canvas, w, h, &mark.cmd, target_rect);
        }

        if !self.use_argb {
            let rects = build_bounding_rects(&self.canvas, w, h);
            apply_bounding_shape(&self.conn, self.win, &rects).map_err(|e| xerr(&e))?;
        }

        if !self.mapped {
            // Re-assert override_redirect and raise above normal windows without touching focus.
            let _ = self.conn.change_window_attributes(
                self.win,
                &ChangeWindowAttributesAux::new().override_redirect(1),
            );
            self.conn
                .map_window(self.win)
                .map_err(|e| xerr(&e))?
                .check()
                .map_err(|e| xerr(&e))?;
            self.conn
                .configure_window(
                    self.win,
                    &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
                )
                .map_err(|e| xerr(&e))?;
            self.mapped = true;
        } else {
            let _ = self.conn.configure_window(
                self.win,
                &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
            );
        }

        // Upload canvas in bounded horizontal strips.
        let row_bytes = w * 4;
        let max_req = self
            .conn
            .maximum_request_bytes()
            .saturating_sub(1024)
            .clamp(4096, 256 * 1024);
        let rows_per_chunk = (max_req / row_bytes.max(1)).clamp(1, usize::from(self.height));

        let mut y = 0usize;
        while y < h {
            let chunk_h = (h - y).min(rows_per_chunk);
            let slice = &self.canvas[y * row_bytes..(y + chunk_h) * row_bytes];
            // On non-composited fallback, skip all-zero strips to save X11 traffic.
            if self.use_argb || slice.iter().any(|&b| b != 0) {
                self.conn
                    .put_image(
                        ImageFormat::Z_PIXMAP,
                        self.win,
                        self.gc,
                        self.width,
                        chunk_h as u16,
                        0,
                        y as i16,
                        0,
                        self.depth,
                        slice,
                    )
                    .map_err(|e| xerr(&e))?;
            }
            y += chunk_h;
        }
        self.conn.flush().map_err(|e| xerr(&e))?;
        Ok(())
    }

    fn cleanup(&mut self) {
        if self.mapped {
            let _ = self.conn.unmap_window(self.win);
            self.mapped = false;
        }
        let _ = self.conn.free_gc(self.gc);
        let _ = self.conn.destroy_window(self.win);
        if let Some(cmap) = self.colormap.take() {
            let _ = self.conn.free_colormap(cmap);
        }
        let _ = self.conn.flush();
    }
}

fn is_compositor_active(conn: &RustConnection, screen: usize) -> bool {
    let name = format!("_NET_WM_CM_S{screen}");
    let Ok(cookie) = conn.intern_atom(false, name.as_bytes()) else {
        return false;
    };
    let Ok(atom) = cookie.reply().map(|r| r.atom) else {
        return false;
    };
    conn.get_selection_owner(atom)
        .ok()
        .and_then(|c| c.reply().ok())
        .is_some_and(|r| r.owner != 0)
}

fn find_argb32_visual(setup: &xproto::Setup, screen: usize) -> Option<u32> {
    setup
        .roots
        .get(screen)?
        .allowed_depths
        .iter()
        .filter(|d| d.depth == 32)
        .flat_map(|d| d.visuals.iter())
        .find(|v| {
            v.class == VisualClass::TRUE_COLOR
                && v.red_mask == 0xff0000
                && v.green_mask == 0xff00
                && v.blue_mask == 0xff
        })
        .map(|v| v.visual_id)
}

fn apply_ewmh_hints(conn: &RustConnection, win: Window) {
    let intern = |name: &[u8]| -> Option<u32> {
        conn.intern_atom(false, name)
            .ok()?
            .reply()
            .ok()
            .map(|r| r.atom)
    };
    if let (Some(wt), Some(notif)) = (
        intern(b"_NET_WM_WINDOW_TYPE"),
        intern(b"_NET_WM_WINDOW_TYPE_NOTIFICATION"),
    ) {
        let data = notif.to_ne_bytes();
        let _ = conn.change_property(PropMode::REPLACE, win, wt, AtomEnum::ATOM, 32, 1, &data);
    }
    if let (Some(st), Some(above), Some(skip_tb), Some(skip_pg)) = (
        intern(b"_NET_WM_STATE"),
        intern(b"_NET_WM_STATE_ABOVE"),
        intern(b"_NET_WM_STATE_SKIP_TASKBAR"),
        intern(b"_NET_WM_STATE_SKIP_PAGER"),
    ) {
        let mut bytes = Vec::with_capacity(12);
        bytes.extend_from_slice(&above.to_ne_bytes());
        bytes.extend_from_slice(&skip_tb.to_ne_bytes());
        bytes.extend_from_slice(&skip_pg.to_ne_bytes());
        let _ = conn.change_property(PropMode::REPLACE, win, st, AtomEnum::ATOM, 32, 3, &bytes);
    }
}

fn apply_empty_input_shape(conn: &RustConnection, win: Window) -> Result<(), String> {
    let empty = conn.generate_id().map_err(|e| e.to_string())?;
    conn.xfixes_create_region(empty, &[])
        .map_err(|e| e.to_string())?
        .check()
        .map_err(|e| e.to_string())?;
    let set_res = conn
        .xfixes_set_window_shape_region(win, shape::SK::INPUT, 0, 0, empty)
        .map_err(|e| e.to_string())
        .and_then(|c| c.check().map_err(|e| e.to_string()));
    let _ = conn.xfixes_destroy_region(empty);
    set_res
}

fn apply_bounding_shape(
    conn: &RustConnection,
    win: Window,
    rects: &[Rectangle],
) -> Result<(), String> {
    if rects.is_empty() {
        conn.shape_rectangles(
            shape::SO::SET,
            shape::SK::BOUNDING,
            ClipOrdering::UNSORTED,
            win,
            0,
            0,
            &[],
        )
        .map_err(|e| e.to_string())?
        .check()
        .map_err(|e| e.to_string())?;
        return Ok(());
    }
    for (idx, chunk) in rects.chunks(SHAPE_RECT_CHUNK).enumerate() {
        let op = if idx == 0 {
            shape::SO::SET
        } else {
            shape::SO::UNION
        };
        conn.shape_rectangles(
            op,
            shape::SK::BOUNDING,
            ClipOrdering::UNSORTED,
            win,
            0,
            0,
            chunk,
        )
        .map_err(|e| e.to_string())?
        .check()
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

// ---- Software rasterizer & ShapeBounding run-length builder ------------------------------------

fn parse_rgba(hex: &str, opacity: f64) -> [u8; 4] {
    let s = hex.strip_prefix('#').unwrap_or(hex);
    let byte = |i: usize| u8::from_str_radix(s.get(i..i + 2).unwrap_or("FF"), 16).unwrap_or(0xFF);
    let r = byte(0);
    let g = byte(2);
    let b = byte(4);
    let base_a = if s.len() == 8 { byte(6) } else { 255 };
    let a = ((f64::from(base_a) * opacity.clamp(0.0, 1.0)).round() as i32).clamp(0, 255) as u8;
    [r, g, b, a]
}

fn blend_px(canvas: &mut [u8], w: usize, h: usize, x: i32, y: i32, rgba: [u8; 4], cov: f64) {
    if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 || cov <= 0.0 {
        return;
    }
    let sa = ((f64::from(rgba[3]) * cov.clamp(0.0, 1.0)).round() as u32).min(255);
    if sa == 0 {
        return;
    }
    let idx = (y as usize * w + x as usize) * 4;
    let sr = (u32::from(rgba[0]) * sa + 127) / 255;
    let sg = (u32::from(rgba[1]) * sa + 127) / 255;
    let sb = (u32::from(rgba[2]) * sa + 127) / 255;
    let inv = 255 - sa;
    let db = u32::from(canvas[idx]);
    let dg = u32::from(canvas[idx + 1]);
    let dr = u32::from(canvas[idx + 2]);
    let da = u32::from(canvas[idx + 3]);
    canvas[idx] = (sb + (db * inv + 127) / 255).min(255) as u8;
    canvas[idx + 1] = (sg + (dg * inv + 127) / 255).min(255) as u8;
    canvas[idx + 2] = (sr + (dr * inv + 127) / 255).min(255) as u8;
    canvas[idx + 3] = (sa + (da * inv + 127) / 255).min(255) as u8;
}

fn draw_disc(canvas: &mut [u8], w: usize, h: usize, cx: f64, cy: f64, radius: f64, rgba: [u8; 4]) {
    let r = radius.max(0.5);
    let x0 = ((cx - r - 1.0).floor() as i32).max(0);
    let y0 = ((cy - r - 1.0).floor() as i32).max(0);
    let x1 = ((cx + r + 1.0).ceil() as i32).min(w as i32 - 1);
    let y1 = ((cy + r + 1.0).ceil() as i32).min(h as i32 - 1);
    for py in y0..=y1 {
        let dy = f64::from(py) + 0.5 - cy;
        for px in x0..=x1 {
            let dx = f64::from(px) + 0.5 - cx;
            let dist = (dx * dx + dy * dy).sqrt();
            let cov = (r + 0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_px(canvas, w, h, px, py, rgba, cov);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_segment(
    canvas: &mut [u8],
    w: usize,
    h: usize,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    stroke: f64,
    rgba: [u8; 4],
) {
    let half = (stroke * 0.5).max(0.5);
    let vx = x2 - x1;
    let vy = y2 - y1;
    let len2 = vx * vx + vy * vy;
    if len2 < 1e-6 {
        draw_disc(canvas, w, h, x1, y1, half, rgba);
        return;
    }
    let min_x = (x1.min(x2) - half - 1.0).floor() as i32;
    let max_x = (x1.max(x2) + half + 1.0).ceil() as i32;
    let min_y = (y1.min(y2) - half - 1.0).floor() as i32;
    let max_y = (y1.max(y2) + half + 1.0).ceil() as i32;
    let x0 = min_x.max(0);
    let x1i = max_x.min(w as i32 - 1);
    let y0 = min_y.max(0);
    let y1i = max_y.min(h as i32 - 1);
    for py in y0..=y1i {
        let fy = f64::from(py) + 0.5;
        for px in x0..=x1i {
            let fx = f64::from(px) + 0.5;
            let t = (((fx - x1) * vx + (fy - y1) * vy) / len2).clamp(0.0, 1.0);
            let proj_x = x1 + t * vx;
            let proj_y = y1 + t * vy;
            let dist = ((fx - proj_x).powi(2) + (fy - proj_y).powi(2)).sqrt();
            let cov = (half + 0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_px(canvas, w, h, px, py, rgba, cov);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_ellipse_stroke(
    canvas: &mut [u8],
    w: usize,
    h: usize,
    rx: f64,
    ry: f64,
    rw: f64,
    rh: f64,
    stroke: f64,
    rgba: [u8; 4],
) {
    let cx = rx + rw * 0.5;
    let cy = ry + rh * 0.5;
    let a = (rw * 0.5).max(1.0);
    let b = (rh * 0.5).max(1.0);
    let half = (stroke * 0.5).max(0.5);
    let x0 = ((rx - half - 1.0).floor() as i32).max(0);
    let y0 = ((ry - half - 1.0).floor() as i32).max(0);
    let x1 = ((rx + rw + half + 1.0).ceil() as i32).min(w as i32 - 1);
    let y1 = ((ry + rh + half + 1.0).ceil() as i32).min(h as i32 - 1);
    let inv_a2 = 1.0 / (a * a);
    let inv_b2 = 1.0 / (b * b);
    for py in y0..=y1 {
        let dy = f64::from(py) + 0.5 - cy;
        for px in x0..=x1 {
            let dx = f64::from(px) + 0.5 - cx;
            let f = dx * dx * inv_a2 + dy * dy * inv_b2 - 1.0;
            let gx = 2.0 * dx * inv_a2;
            let gy = 2.0 * dy * inv_b2;
            let grad = (gx * gx + gy * gy).sqrt();
            let dist = if grad > 1e-6 {
                f.abs() / grad
            } else {
                a.min(b)
            };
            let cov = (half + 0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_px(canvas, w, h, px, py, rgba, cov);
            }
        }
    }
}

pub(crate) fn rasterize_command(
    canvas: &mut [u8],
    w: usize,
    h: usize,
    cmd: &AnnotationDrawCommand,
    target_rect: [f64; 4],
) {
    let [ox, oy, ow, oh] = target_rect;
    let rgba = parse_rgba(&cmd.style.color, cmd.style.opacity);
    let stroke = cmd.style.stroke_pt.clamp(1.0, 64.0);
    let map_x = |nx: f64| ox + nx * ow;
    let map_y = |ny: f64| oy + ny * oh;

    match (cmd.shape, &cmd.geometry) {
        (AnnotationShapeKind::Rectangle, AnnotationGeometry::Rect { x, y, w: rw, h: rh }) => {
            let (x0, y0) = (map_x(*x), map_y(*y));
            let (x1, y1) = (map_x(x + rw), map_y(y + rh));
            draw_segment(canvas, w, h, x0, y0, x1, y0, stroke, rgba);
            draw_segment(canvas, w, h, x1, y0, x1, y1, stroke, rgba);
            draw_segment(canvas, w, h, x1, y1, x0, y1, stroke, rgba);
            draw_segment(canvas, w, h, x0, y1, x0, y0, stroke, rgba);
        }
        (AnnotationShapeKind::Ellipse, AnnotationGeometry::Rect { x, y, w: rw, h: rh }) => {
            draw_ellipse_stroke(
                canvas,
                w,
                h,
                map_x(*x),
                map_y(*y),
                rw * ow,
                rh * oh,
                stroke,
                rgba,
            );
        }
        (
            AnnotationShapeKind::Line | AnnotationShapeKind::Underline,
            AnnotationGeometry::Segment { x1, y1, x2, y2 },
        ) => {
            let sw = if cmd.shape == AnnotationShapeKind::Underline {
                stroke.max(2.0)
            } else {
                stroke
            };
            draw_segment(
                canvas,
                w,
                h,
                map_x(*x1),
                map_y(*y1),
                map_x(*x2),
                map_y(*y2),
                sw,
                rgba,
            );
        }
        (AnnotationShapeKind::Arrow, AnnotationGeometry::Segment { x1, y1, x2, y2 }) => {
            let (sx1, sy1, sx2, sy2) = (map_x(*x1), map_y(*y1), map_x(*x2), map_y(*y2));
            draw_segment(canvas, w, h, sx1, sy1, sx2, sy2, stroke, rgba);
            let angle = (sy2 - sy1).atan2(sx2 - sx1);
            let head_len = (stroke * 4.0).clamp(12.0, 48.0);
            let spread = std::f64::consts::FRAC_PI_6; // 30 degrees
            for delta in [spread, -spread] {
                let wx = sx2 - head_len * (angle + delta).cos();
                let wy = sy2 - head_len * (angle + delta).sin();
                draw_segment(canvas, w, h, sx2, sy2, wx, wy, stroke, rgba);
            }
        }
        (AnnotationShapeKind::Freehand, AnnotationGeometry::Points { points }) => {
            for seg in points.windows(2) {
                draw_segment(
                    canvas,
                    w,
                    h,
                    map_x(seg[0][0]),
                    map_y(seg[0][1]),
                    map_x(seg[1][0]),
                    map_y(seg[1][1]),
                    stroke,
                    rgba,
                );
            }
        }
        (AnnotationShapeKind::Laser, AnnotationGeometry::Point { x, y }) => {
            let (cx, cy) = (map_x(*x), map_y(*y));
            let outer_r = (stroke * 2.5).clamp(10.0, 40.0);
            let inner_r = (stroke * 1.1).clamp(4.0, 18.0);
            let halo = [
                rgba[0],
                rgba[1],
                rgba[2],
                ((u16::from(rgba[3]) * 115) / 255) as u8,
            ];
            draw_disc(canvas, w, h, cx, cy, outer_r, halo);
            draw_disc(canvas, w, h, cx, cy, inner_r, rgba);
        }
        _ => {}
    }
}

/// Convert non-transparent pixels (`alpha > 0`) into vertically coalesced X11 `Rectangle` runs
/// for `ShapeBounding` on non-composited X11 servers (such as Xvfb).
pub(crate) fn build_bounding_rects(canvas: &[u8], w: usize, h: usize) -> Vec<Rectangle> {
    let mut rects: Vec<Rectangle> = Vec::new();
    let mut active_prev: Vec<(u16, u16, usize)> = Vec::new(); // (x, width, rect_idx)

    for y in 0..h {
        let row = &canvas[y * w * 4..(y + 1) * w * 4];
        let mut active_curr: Vec<(u16, u16, usize)> = Vec::new();
        let mut x = 0usize;
        while x < w {
            while x < w && row[x * 4 + 3] == 0 {
                x += 1;
            }
            if x >= w {
                break;
            }
            let start = x;
            while x < w && row[x * 4 + 3] > 0 {
                x += 1;
            }
            let rx = start as u16;
            let rw = (x - start) as u16;
            if let Some(&(_, _, prev_idx)) = active_prev
                .iter()
                .find(|&&(px, pw, _)| px == rx && pw == rw)
            {
                rects[prev_idx].height = rects[prev_idx].height.saturating_add(1);
                active_curr.push((rx, rw, prev_idx));
            } else {
                let idx = rects.len();
                rects.push(Rectangle {
                    x: rx as i16,
                    y: y as i16,
                    width: rw,
                    height: 1,
                });
                active_curr.push((rx, rw, idx));
            }
        }
        active_prev = active_curr;
    }
    rects
}

#[cfg(test)]
mod tests {
    use super::*;
    use monio_native_core::annotation::AnnotationStyle;

    fn cmd(shape: AnnotationShapeKind, geometry: AnnotationGeometry) -> AnnotationDrawCommand {
        AnnotationDrawCommand {
            annotation_id: "ann_1".into(),
            session_id: "s1".into(),
            layer_id: "default".into(),
            revision: 1,
            shape,
            geometry,
            style: AnnotationStyle {
                color: "#FF0000".into(),
                stroke_pt: 4.0,
                opacity: 1.0,
            },
            ttl_ms: Some(5000),
            anchor: None,
        }
    }

    #[test]
    fn all_annotation_shapes_rasterize_and_produce_bounding_rects() {
        let (w, h) = (200usize, 150usize);
        let target = [0.0, 0.0, w as f64, h as f64];
        let cases = [
            cmd(
                AnnotationShapeKind::Rectangle,
                AnnotationGeometry::Rect {
                    x: 0.1,
                    y: 0.1,
                    w: 0.4,
                    h: 0.4,
                },
            ),
            cmd(
                AnnotationShapeKind::Ellipse,
                AnnotationGeometry::Rect {
                    x: 0.2,
                    y: 0.2,
                    w: 0.5,
                    h: 0.5,
                },
            ),
            cmd(
                AnnotationShapeKind::Line,
                AnnotationGeometry::Segment {
                    x1: 0.1,
                    y1: 0.1,
                    x2: 0.9,
                    y2: 0.9,
                },
            ),
            cmd(
                AnnotationShapeKind::Underline,
                AnnotationGeometry::Segment {
                    x1: 0.1,
                    y1: 0.8,
                    x2: 0.8,
                    y2: 0.8,
                },
            ),
            cmd(
                AnnotationShapeKind::Arrow,
                AnnotationGeometry::Segment {
                    x1: 0.1,
                    y1: 0.5,
                    x2: 0.8,
                    y2: 0.5,
                },
            ),
            cmd(
                AnnotationShapeKind::Freehand,
                AnnotationGeometry::Points {
                    points: vec![[0.1, 0.2], [0.4, 0.6], [0.8, 0.3]],
                },
            ),
            cmd(
                AnnotationShapeKind::Laser,
                AnnotationGeometry::Point { x: 0.5, y: 0.5 },
            ),
        ];

        for c in cases {
            let mut canvas = vec![0u8; w * h * 4];
            rasterize_command(&mut canvas, w, h, &c, target);
            let painted = canvas
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[3] > 0)
                .count();
            assert!(painted > 10, "shape {:?} painted {painted} pixels", c.shape);
            let rects = build_bounding_rects(&canvas, w, h);
            assert!(
                !rects.is_empty(),
                "shape {:?} produced no ShapeBounding rects",
                c.shape
            );
            // Red channel must dominate over green/blue for #FF0000.
            let red_px = canvas
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[3] > 128 && p[2] > 200 && p[1] == 0 && p[0] == 0)
                .count();
            assert!(
                red_px > 0,
                "shape {:?} did not paint expected red BGRA pixels",
                c.shape
            );
        }
    }

    #[test]
    fn rectangle_leaves_interior_transparent_for_shape_bounding() {
        let (w, h) = (100usize, 100usize);
        let mut canvas = vec![0u8; w * h * 4];
        let c = cmd(
            AnnotationShapeKind::Rectangle,
            AnnotationGeometry::Rect {
                x: 0.1,
                y: 0.1,
                w: 0.8,
                h: 0.8,
            },
        );
        rasterize_command(&mut canvas, w, h, &c, [0.0, 0.0, 100.0, 100.0]);
        // Center (50, 50) must be completely transparent so underlying windows show through.
        let center = (50 * w + 50) * 4;
        assert_eq!(canvas[center + 3], 0);
        // Top border (50, 10) must be opaque red.
        let top = (10 * w + 50) * 4;
        assert!(canvas[top + 3] > 200);
        assert!(canvas[top + 2] > 200);
    }
}
