use crate::options::HostOptions;
use crate::transport::{self, Listener, Stream};
use monio_native_core::capture::{Hub, Provider};
use monio_native_core::error::{ErrorCode, RpcError};
use monio_native_core::permissions::{PermissionProbe, SyntheticProbe};
use monio_native_core::protocol::*;
use monio_native_core::wire::{self, MAX_FRAME};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAX_CONNECTIONS: usize = 32;
const MAX_SUBS: usize = 8;
const MAX_ID_LEN: usize = 64;
const MAX_OPS: usize = 256;
#[cfg_attr(windows, allow(dead_code))]
const MAX_TICKETS: usize = 64;
#[cfg_attr(windows, allow(dead_code))]
const MAX_TICKETS_PER_SESSION: usize = 8;
#[cfg_attr(windows, allow(dead_code))]
const MAX_DATA_PER_SESSION: usize = 4;
/// Hard cap for one raw data-channel frame; a larger one is dropped (the reader gets an error header).
#[cfg_attr(windows, allow(dead_code))]
const MAX_DATA_FRAME: usize = 64 * 1024 * 1024;
const STALE_AFTER_MS: u64 = 2000;

/// Stand-in for the host's local consent UI. Default is deny-all (no pixels).
#[derive(Clone, Debug)]
pub enum Approve {
    None,
    All,
    Apps(Vec<String>),
}

/// Desktop-control providers (one per group). A group whose cargo feature is on but whose provider is absent is
/// reported `backendUnavailable` and never granted.
#[derive(Default, Clone)]
pub struct DesktopBackends {
    #[cfg(feature = "window")]
    pub windows: Option<Arc<dyn monio_native_core::window::WindowProvider>>,
    #[cfg(feature = "window")]
    pub window_manage: Option<Arc<dyn monio_native_core::window::WindowManageProvider>>,
    #[cfg(feature = "ui-tree")]
    pub ui: Option<Arc<dyn monio_native_core::uitree::UiTreeProvider>>,
    #[cfg(feature = "input-control")]
    pub input: Option<Arc<dyn monio_native_core::input::InputProvider>>,
    /// Group `record`: provider, recordings directory, limits and indicator (host-owner settings). Nothing here can
    /// start a recording; only the `record.start` RPC does.
    #[cfg(feature = "record")]
    pub record: Option<crate::record::RecordConfig>,
    /// Group `display`: screenshot provider (SIMULATED with `--synthetic`, REAL `monio-display-helper`).
    #[cfg(feature = "display")]
    pub display: Option<Arc<dyn monio_native_core::display::DisplayProvider>>,
    /// Group `trajectory`: directory, limits, retention and export policy (host-owner settings). Nothing here can
    /// start a trajectory; only the `trajectory.start` RPC does.
    #[cfg(feature = "trajectory")]
    pub trajectory: Option<crate::trajectory::TrajectoryConfig>,
    /// Groups `input-hook` / `input-inject` (G14): policy, providers, indicator. Nothing here installs a hook or
    /// injects; only the `inputhook.start` / `inputinject.send` RPCs do.
    #[cfg(any(feature = "input-hook", feature = "input-inject"))]
    pub input_hook: Option<crate::input_hook::InputHookConfig>,
    /// Group `menu` (G6): application menu bar list/invoke provider.
    #[cfg(feature = "menu")]
    pub menu: Option<Arc<dyn monio_native_core::menu::MenuProvider>>,
    /// Group `cursor` (G8): agent cursor overlay provider.
    #[cfg(feature = "cursor")]
    pub cursor: Option<Arc<dyn monio_native_core::cursor::CursorProvider>>,
    /// Automatically show/move/click the agent cursor during `input.act`.
    #[cfg(feature = "cursor")]
    pub auto_cursor: bool,
    /// Group `annotation` (A0-A1): click-through transparent vector annotation overlay provider.
    #[cfg(feature = "annotation")]
    pub annotation: Option<Arc<dyn monio_native_core::annotation::AnnotationProvider>>,
    /// Group `encode` (G16): video/audio streaming encoder provider.
    #[cfg(feature = "encode")]
    pub encode: Option<Arc<dyn monio_native_core::encode::EncoderProvider>>,
    /// Group `scroll-capture` (G17): scrolling screenshot capture provider.
    #[cfg(feature = "scroll-capture")]
    pub scroll_capture: Option<Arc<dyn monio_native_core::scroll_capture::ScrollCaptureProvider>>,
    /// Group `obs`: enable loopback HTTP + WebSocket OBS browser-source bridge (never listens until `obs.start` / `obs.publish`).
    #[cfg(feature = "obs")]
    pub obs_enabled: bool,
}

/// State of a capability group in this running host, derived from the group registry (`capabilities.toml`):
/// `available` only when this host implements the group, its cargo feature (if any) is on AND its provider exists;
/// `backendUnavailable` when compiled in but no provider was configured; otherwise `notCompiledIn`. Anything not
/// `available` is refused at `session.open` even when the operator passed `--grant` or a policy would allow it
/// (a cut build must not advertise or grant what it lacks). `ui-act` is the SIMULATED fixture action only.
fn group_state(sh: &Shared, id: &str) -> &'static str {
    let _ = sh;
    match id {
        "core" | "screen" | "ui-act" | "batch" => "available",
        "audio-system" if cfg!(feature = "audio") => "available",
        #[cfg(feature = "window")]
        "window" => {
            if sh.desktop.windows.is_some() || sh.desktop.window_manage.is_some() {
                "available"
            } else {
                "backendUnavailable"
            }
        }
        #[cfg(feature = "input-control")]
        "input-control" => {
            if sh.desktop.input.is_some() {
                "available"
            } else {
                "backendUnavailable"
            }
        }
        #[cfg(feature = "ui-tree")]
        "ui-tree" => {
            if sh.desktop.ui.is_some() {
                "available"
            } else {
                "backendUnavailable"
            }
        }
        // Available only with a provider, a private locked recordings directory and an indicator hook.
        #[cfg(feature = "record")]
        "record" => {
            if sh.record.available() {
                "available"
            } else {
                "backendUnavailable"
            }
        }
        #[cfg(feature = "display")]
        "display" => {
            if sh.display.available() {
                "available"
            } else {
                "backendUnavailable"
            }
        }
        // Available only with a private, locked trajectory directory.
        #[cfg(feature = "trajectory")]
        "trajectory" => {
            if sh.traj.available() {
                "available"
            } else {
                "backendUnavailable"
            }
        }
        #[cfg(feature = "input-hook")]
        "input-hook" => sh.hook.hook_group_state(),
        #[cfg(feature = "input-inject")]
        "input-inject" => sh.hook.inject_group_state(),
        #[cfg(feature = "menu")]
        "menu" => {
            if sh.desktop.menu.is_some() {
                "available"
            } else {
                "backendUnavailable"
            }
        }
        #[cfg(feature = "cursor")]
        "cursor" => {
            if sh.cursor.available() {
                "available"
            } else {
                "backendUnavailable"
            }
        }
        #[cfg(feature = "annotation")]
        "annotation" => {
            if sh.annotation.available() {
                "available"
            } else {
                "backendUnavailable"
            }
        }
        #[cfg(feature = "encode")]
        "encode" => {
            if sh.encode.available() {
                "available"
            } else {
                "backendUnavailable"
            }
        }
        #[cfg(feature = "scroll-capture")]
        "scroll-capture" => {
            if sh.scroll_capture.available() {
                "available"
            } else {
                "backendUnavailable"
            }
        }
        #[cfg(feature = "obs")]
        "obs" => {
            if sh.obs.available() {
                "available"
            } else {
                "backendUnavailable"
            }
        }
        _ => "notCompiledIn",
    }
}

pub const FOREGROUND_RELEASE_DISABLED_MSG: &str = "foreground input mode is disabled in release builds pending R16-1/R16-2 foreground isolation hardening";

#[cfg(feature = "input-control")]
fn foreground_enabled(sh: &Shared) -> bool {
    cfg!(debug_assertions) && sh.foreground_enabled.load(Ordering::SeqCst)
}

/// Why a capability cannot be granted by this build (None: the build can grant it).
fn missing_reason(sh: &Shared, capability: &str) -> Option<&'static str> {
    #[cfg(feature = "input-control")]
    if capability == "input.control.foreground" && !foreground_enabled(sh) {
        return Some("foregroundModeUnsupported");
    }
    // G14: policyMissing, indicatorMissing, consentNeeded or `policy` (keys/grab not allowed by the host owner).
    #[cfg(any(feature = "input-hook", feature = "input-inject"))]
    if let Some(r) = sh.hook.missing_reason(capability) {
        return r;
    }
    match monio_native_core::registry::group_of(capability) {
        None => Some("notCompiledIn"),
        Some(g) => match group_state(sh, g.id) {
            // Acting needs the OS permission; read it without prompting and deny up front when it is missing.
            #[cfg(feature = "input-control")]
            "available"
                if g.id == "input-control"
                    && sh.desktop.input.as_ref().and_then(|i| i.trusted()) == Some(false) =>
            {
                Some("consentNeeded")
            }
            #[cfg(feature = "menu")]
            "available"
                if g.id == "menu"
                    && sh.desktop.menu.as_ref().and_then(|m| m.trusted()) == Some(false) =>
            {
                Some("consentNeeded")
            }
            #[cfg(feature = "window")]
            "available" if capability == "window.list" && sh.desktop.windows.is_none() => {
                Some("backendUnavailable")
            }
            #[cfg(feature = "window")]
            "available" if capability == "window.manage" && sh.desktop.window_manage.is_none() => {
                Some("backendUnavailable")
            }
            "available" => None,
            // Say which part is missing: indicatorMissing, storageUnavailable or backendUnavailable.
            #[cfg(feature = "record")]
            "backendUnavailable" if g.id == "record" => Some(sh.record.denied_reason()),
            #[cfg(feature = "trajectory")]
            "backendUnavailable" if g.id == "trajectory" => Some(sh.traj.denied_reason()),
            r => Some(r),
        },
    }
}

/// `host.describe`: what this exact build can and cannot do, so a client feature-detects instead of guessing.
fn describe(sh: &Shared) -> Value {
    use monio_native_core::registry::GROUPS;
    let groups: Vec<Value> = GROUPS
        .iter()
        .map(|g| {
            let state = group_state(sh, g.id);
            let mut v = json!({"id": g.id, "state": state, "risk": g.risk});
            if g.id == "ui-act" {
                v["detail"] = json!("SIMULATED fixture action only");
            }
            #[cfg(feature = "window")]
            if g.id == "window" {
                if let Some(w) = &sh.desktop.windows {
                    v["provider"] = json!(w.name());
                    v["simulated"] = json!(w.is_simulated());
                }
                if let Some(m) = &sh.desktop.window_manage {
                    v["manageProvider"] = json!(m.name());
                    v["accessibility"] = json!(m.trusted());
                    if sh.desktop.windows.is_none() {
                        v["simulated"] = json!(m.is_simulated());
                    }
                    v["detail"] = json!(
                        "window.list and window.manage (focus, setFrame, launchApp, killApp)"
                    );
                } else {
                    v["detail"] = json!("window.list available; window.manage backendUnavailable");
                }
            }
            #[cfg(feature = "input-control")]
            if g.id == "input-control"
                && let Some(i) = &sh.desktop.input
            {
                v["provider"] = json!(i.name());
                v["simulated"] = json!(i.is_simulated());
                v["accessibility"] = json!(i.trusted());
            }
            #[cfg(feature = "ui-tree")]
            if g.id == "ui-tree"
                && let Some(u) = &sh.desktop.ui
            {
                v["provider"] = json!(u.name());
                v["simulated"] = json!(u.is_simulated());
            }
            #[cfg(feature = "display")]
            if g.id == "display" {
                sh.display.describe(&mut v);
            }
            #[cfg(feature = "record")]
            if g.id == "record" {
                sh.record.describe(&mut v);
            }
            #[cfg(feature = "trajectory")]
            if g.id == "trajectory" {
                sh.traj.describe(&mut v);
            }
            #[cfg(feature = "input-hook")]
            if g.id == "input-hook" {
                sh.hook.describe(g.id, &mut v);
            }
            #[cfg(feature = "input-inject")]
            if g.id == "input-inject" {
                sh.hook.describe(g.id, &mut v);
            }
            #[cfg(feature = "menu")]
            if g.id == "menu"
                && let Some(m) = &sh.desktop.menu
            {
                v["provider"] = json!(m.name());
                v["simulated"] = json!(m.is_simulated());
                v["accessibility"] = json!(m.trusted());
            }
            #[cfg(feature = "cursor")]
            if g.id == "cursor" {
                sh.cursor.describe(&mut v);
            }
            #[cfg(feature = "annotation")]
            if g.id == "annotation" {
                sh.annotation.describe(&mut v);
            }
            #[cfg(feature = "encode")]
            if g.id == "encode" {
                sh.encode.describe(&mut v);
            }
            #[cfg(feature = "scroll-capture")]
            if g.id == "scroll-capture" {
                sh.scroll_capture.describe(&mut v);
            }
            #[cfg(feature = "obs")]
            if g.id == "obs" {
                sh.obs.describe(&mut v);
            }
            v
        })
        .collect();
    let caps: Vec<Value> = GROUPS
        .iter()
        .flat_map(|g| {
            let state = group_state(sh, g.id);
            g.capabilities.iter().map(move |c| {
                json!({"id": c, "group": g.id, "compiled": state != "notCompiledIn", "available": state == "available"})
            })
        })
        .collect();
    // Group-specific methods are listed when their group is compiled in (a compiled group without a provider
    // still answers them, with `unsupported` + reason `backendUnavailable`).
    let mut methods: Vec<&str> = SERVED_METHODS.to_vec();
    for g in GROUPS {
        if group_state(sh, g.id) != "notCompiledIn" {
            methods.extend(g.rpc_methods.iter().copied());
        }
    }
    json!({
        "protocol": {"major": PROTOCOL_MAJOR, "minor": PROTOCOL_MINOR},
        "protocolVersion": version_string((PROTOCOL_MAJOR, PROTOCOL_MINOR)),
        "minClientVersion": version_string(MIN_CLIENT_VERSION),
        "build": {"version": env!("CARGO_PKG_VERSION"), "registry": 1},
        "hostEpoch": sh.hub.host_epoch,
        "hostId": sh.hub.host_epoch,
        "groups": groups,
        "capabilities": caps,
        "methods": methods,
        "mcpTools": [],
    })
}

/// Methods `dispatch` serves in this build (kept next to it; a test checks each one is answered).
const SERVED_METHODS: &[&str] = &[
    "host.describe",
    "host.health",
    "session.open",
    "session.stop",
    "session.close",
    "permissions.check",
    "targets.list",
    "targets.pick",
    "capture.subscribe",
    "capture.latest",
    "capture.next",
    "capture.unsubscribe",
    "action.commit",
];

/// Decides which of the requested capabilities a session may have: `(client label, requested) -> allowed`.
/// The label is self-declared and untrusted. A panic denies everything (fail closed).
/// (kernel-observed peer, self-declared client label, capabilities still requested) -> capabilities allowed.
pub type SessionPolicy =
    Arc<dyn Fn(&crate::peer::PeerInfo, &str, &[String]) -> Vec<String> + Send + Sync>;

pub struct HostConfig {
    pub runtime_dir: PathBuf,
    pub approve: Approve,
    pub granted_capabilities: Vec<String>,
    /// Embedder-supplied token (e.g. passed over an inherited fd). When set, NO token file is written.
    pub token: Option<String>,
    /// Total time allowed for hello (ms); 0 = default 10 000.
    pub preauth_ms: u64,
    /// Session lease in ms, renewed by every authenticated call; 0 = default 15 minutes.
    pub lease_ms: u64,
    /// Optional per-session approval (user prompt, app policy) applied on top of `granted_capabilities`.
    pub session_policy: Option<SessionPolicy>,
    /// Optional dynamic per-target approval policy consulted ONLY when `approve` is `Approve::None`.
    /// Panic inside the closure is caught and treated as `false` (fail closed).
    pub target_policy: Option<crate::approval::TargetPolicy>,
    /// Refuse the legacy bearer-token hello; only the HMAC challenge handshake authenticates.
    pub require_challenge: bool,
    /// macOS: code-signing requirement the connecting process must satisfy (audit-token based), e.g.
    /// `identifier "one.monio.m02probe"`. Checked right after the same-uid check; failure closes the connection.
    pub peer_requirement: Option<String>,
}

pub struct RunningHost {
    pub socket: PathBuf,
    pub token_path: PathBuf,
    pub hub: Arc<Hub>,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    _lock: transport::Lock, // exclusive lock held for the host's lifetime
}
impl RunningHost {
    /// Host-side hard stop of one session; does not wait for the client or any blocked read.
    pub fn stop_session(&self, id: &str) -> bool {
        let s = self.shared.sessions.lock().unwrap().get(id).cloned();
        s.map(|s| stop_now(&self.shared, &s)).is_some()
    }
    /// Debug-only test seam to exercise release-mode foreground disabling without weakening release builds.
    #[cfg(all(debug_assertions, feature = "input-control"))]
    #[doc(hidden)]
    pub fn set_foreground_enabled_for_test(&self, enabled: bool) {
        self.shared
            .foreground_enabled
            .store(enabled, Ordering::SeqCst);
    }
    /// Host-side global stop: every session's write gate closes and its captures release.
    pub fn stop_all(&self) -> usize {
        let all: Vec<Arc<Session>> = self
            .shared
            .sessions
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect();
        all.iter().for_each(|s| stop_now(&self.shared, s));
        all.len()
    }
    pub fn shutdown(mut self) {
        self.stop_inner();
    }
    fn stop_inner(&mut self) {
        // Recordings end before their sessions do: nothing keeps recording without its host.
        #[cfg(feature = "record")]
        self.shared.record.host_exit();
        // Unexported trajectories are deleted at a clean exit (a kill -9 leaves a recoverable .partial).
        #[cfg(feature = "trajectory")]
        self.shared.traj.host_exit();
        // A global hook (and any grab) never outlives its host.
        #[cfg(any(feature = "input-hook", feature = "input-inject"))]
        self.shared.hook.host_exit();
        #[cfg(feature = "cursor")]
        self.shared.cursor.shutdown();
        #[cfg(feature = "annotation")]
        self.shared.annotation.shutdown();
        #[cfg(feature = "encode")]
        self.shared.encode.shutdown();
        #[cfg(feature = "obs")]
        self.shared.obs.shutdown();
        self.stop.store(true, Ordering::SeqCst);
        transport::wake_listener(&self._lock, &self.socket); // unblock accept
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        // End every authenticated connection: sessions and captures die with the host.
        for st in self.shared.streams.lock().unwrap().values() {
            let _ = st.shutdown(std::net::Shutdown::Both);
        }
        let end = std::time::Instant::now() + Duration::from_secs(3);
        while self.shared.conns.load(Ordering::SeqCst) > 0 && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        // We still hold the flock, so these paths are ours.
        let _ = std::fs::remove_file(&self.socket);
        let _ = std::fs::remove_file(&self.token_path);
        #[cfg(feature = "record")]
        self.shared.record.release_dir_lock();
        #[cfg(feature = "trajectory")]
        self.shared.traj.release_dir_lock();
    }
}
impl Drop for RunningHost {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

struct Session {
    id: String,
    generation: AtomicU64,
    writable: AtomicBool,
    approved: Mutex<HashSet<TargetRef>>,
    caps: HashSet<String>,
    released: std::sync::atomic::AtomicUsize,
    ops: Mutex<HashMap<String, (u64, Value)>>, // opId -> (params hash, result); bounded
    lease_until: Mutex<std::time::Instant>,
    hard_until: std::time::Instant, // a lease can be renewed, never past this
    /// Per-connection key derived at the first successful challenge `host.hello` (`None` for legacy bearer).
    conn_key: Option<String>,
    /// Declared client protocol version `(major, minor)` from `session.open`.
    client_version: (u32, u32),
    /// Sanitized self-declared client label from `session.open` (shown on target approval prompts).
    client_label: String,
    /// Attached data connections; closed when the session stops.
    data_streams: Mutex<Vec<(u64, Stream)>>,
}

enum TicketKind {
    Capture {
        subscription_id: String,
    },
    #[cfg(feature = "audio")]
    Audio {
        subscription_id: String,
    },
    #[cfg(feature = "display")]
    Snapshot {
        snapshot_id: String,
    },
}

struct TicketEntry {
    session_id: String,
    owner_pid: Option<i32>,
    owner_pid_version: Option<i32>,
    kind: TicketKind,
    expires_at: std::time::Instant,
}

struct Shared {
    streams: Mutex<HashMap<u64, Stream>>,
    next_conn: AtomicU64,
    hub: Arc<Hub>,
    token: String,
    approve: Approve,
    host_caps: Vec<String>,
    #[cfg(feature = "input-control")]
    foreground_enabled: AtomicBool,
    preauth: Duration,
    /// Pre-auth deadlines watched by ONE thread: (deadline, stream, authed flag).
    deadlines: Mutex<Vec<(std::time::Instant, Stream, Arc<AtomicBool>)>>,
    lease: Duration,
    policy: Option<SessionPolicy>,
    target_policy: Option<crate::approval::TargetPolicy>,
    dialog_gate: Arc<crate::approval::DialogGate>,
    limiter: crate::approval::ApprovalLimiter,
    require_challenge: bool,
    peer_requirement: Option<String>,
    peer_anchor: crate::peer::PeerAnchor,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    /// One-time data-channel tickets: ticket -> TicketEntry.
    tickets: Mutex<HashMap<String, TicketEntry>>,
    probe: Box<dyn PermissionProbe>,
    conns: AtomicU64,
    counters: Mutex<HashMap<(String, String), u64>>, // simulated fixture state
    #[cfg_attr(
        not(any(
            feature = "window",
            feature = "ui-tree",
            feature = "input-control",
            feature = "menu",
            feature = "record"
        )),
        allow(dead_code)
    )]
    desktop: DesktopBackends,
    #[cfg(feature = "ui-tree")]
    snapshots: monio_native_core::uitree::SnapshotStore,
    #[cfg(feature = "display")]
    display: crate::display::DisplayHost,
    #[cfg(feature = "record")]
    record: crate::record::RecordHost,
    #[cfg(feature = "trajectory")]
    traj: crate::trajectory::TrajHost,
    /// Recording ids `record.start` returned in THIS host process. A `recordingId` that is not one of them but
    /// names a recording on disk was minted by an earlier host process: `stopped` + `hostRestarted`.
    #[cfg(feature = "record")]
    minted_recordings: Mutex<HashSet<String>>,
    #[cfg(any(feature = "input-hook", feature = "input-inject"))]
    hook: crate::input_hook::InputHookHost,
    #[cfg(feature = "cursor")]
    cursor: crate::cursor::CursorHost,
    #[cfg(feature = "annotation")]
    annotation: crate::annotation::AnnotationHost,
    #[cfg(feature = "encode")]
    encode: crate::encode::EncodeHost,
    #[cfg(feature = "scroll-capture")]
    scroll_capture: crate::scroll_capture::ScrollCaptureHost,
    #[cfg(feature = "obs")]
    obs: crate::obs::ObsHost,
}

/// Starts a host with default settings.
pub fn start(cfg: HostConfig, provider: Arc<dyn Provider>) -> std::io::Result<RunningHost> {
    start_with(cfg, provider, DesktopBackends::default())
}

/// `start` with explicit [`HostOptions`] (Windows-branch API; also carries [`HostOptions::peer_anchor`]).
/// Merge note I-1: the macOS `start_with` takes [`DesktopBackends`], so this one has its own name.
pub fn start_with_options(
    cfg: HostConfig,
    provider: Arc<dyn Provider>,
    opts: HostOptions,
) -> std::io::Result<RunningHost> {
    start_with_backends_and_options(cfg, provider, DesktopBackends::default(), opts)
}

/// `start` plus desktop-control providers (groups `window`, ...). Groups without a provider are `backendUnavailable`.
pub fn start_with(
    cfg: HostConfig,
    provider: Arc<dyn Provider>,
    desktop: DesktopBackends,
) -> std::io::Result<RunningHost> {
    start_with_backends_and_options(cfg, provider, desktop, HostOptions::default())
}

/// `start` plus desktop-control providers and optional [`HostOptions`].
pub fn start_with_backends_and_options(
    cfg: HostConfig,
    provider: Arc<dyn Provider>,
    desktop: DesktopBackends,
    opts: HostOptions,
) -> std::io::Result<RunningHost> {
    let HostOptions { peer_anchor } = opts; // exhaustive: a new field does not compile until it is handled here
    let (socket, mut lock) = transport::prepare_endpoint(&cfg.runtime_dir)?;
    if cfg.token.as_ref().is_some_and(|t| t.len() < 32) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "token must be at least 32 bytes",
        ));
    }
    let token = cfg.token.clone().unwrap_or_else(|| random_hex(32));
    let write_token_file = cfg.token.is_none();
    let token_path = cfg.runtime_dir.join("host.token");
    let listener: Listener = transport::bind_listener(&mut lock, &socket)?;
    if write_token_file {
        // Publish the token only after a successful bind, atomically.
        transport::write_token_file(&cfg.runtime_dir, &token_path, &token)?;
    }
    let hub = Hub::new(provider);
    #[cfg(feature = "trajectory")]
    let traj = crate::trajectory::TrajHost::new(desktop.trajectory.clone());
    #[cfg(feature = "record")]
    let record = crate::record::RecordHost::new(desktop.record.clone());
    #[cfg(any(feature = "input-hook", feature = "input-inject"))]
    let hook = crate::input_hook::InputHookHost::new(desktop.input_hook.clone());
    #[cfg(feature = "display")]
    let display = crate::display::DisplayHost::new(desktop.display.clone());
    #[cfg(feature = "cursor")]
    let cursor =
        crate::cursor::CursorHost::new_with_auto(desktop.cursor.clone(), desktop.auto_cursor);
    #[cfg(feature = "annotation")]
    let annotation = crate::annotation::AnnotationHost::new(desktop.annotation.clone());
    #[cfg(feature = "encode")]
    let encode = crate::encode::EncodeHost::with_host_id(&hub.host_epoch, desktop.encode.clone());
    #[cfg(feature = "scroll-capture")]
    let scroll_capture =
        crate::scroll_capture::ScrollCaptureHost::new(desktop.scroll_capture.clone());
    #[cfg(feature = "obs")]
    let obs = crate::obs::ObsHost::new(desktop.obs_enabled);
    let shared = Arc::new(Shared {
        streams: Mutex::new(HashMap::new()),
        next_conn: AtomicU64::new(1),
        hub: hub.clone(),
        token,
        approve: cfg.approve,
        host_caps: cfg.granted_capabilities.clone(),
        #[cfg(feature = "input-control")]
        foreground_enabled: AtomicBool::new(cfg!(debug_assertions)),
        policy: cfg.session_policy,
        target_policy: cfg.target_policy,
        dialog_gate: Arc::new(crate::approval::DialogGate::new()),
        limiter: crate::approval::ApprovalLimiter::new(),
        deadlines: Mutex::new(Vec::new()),
        tickets: Mutex::new(HashMap::new()),
        require_challenge: cfg.require_challenge,
        peer_requirement: cfg.peer_requirement,
        peer_anchor,
        lease: Duration::from_millis(if cfg.lease_ms == 0 {
            15 * 60_000
        } else {
            cfg.lease_ms.min(3_600_000) // clamp: avoids Instant overflow, 1 h max lease
        }),
        preauth: Duration::from_millis(if cfg.preauth_ms == 0 {
            10_000
        } else {
            cfg.preauth_ms
        }),
        sessions: Mutex::new(HashMap::new()),
        probe: Box::new(SyntheticProbe {
            granted: cfg.granted_capabilities,
        }),
        conns: AtomicU64::new(0),
        counters: Mutex::new(HashMap::new()),
        desktop,
        #[cfg(feature = "ui-tree")]
        snapshots: monio_native_core::uitree::SnapshotStore::with_prefix(&hub.host_epoch),
        #[cfg(feature = "display")]
        display,
        #[cfg(feature = "record")]
        record,
        #[cfg(feature = "trajectory")]
        traj,
        #[cfg(feature = "record")]
        minted_recordings: Mutex::new(HashSet::new()),
        #[cfg(any(feature = "input-hook", feature = "input-inject"))]
        hook,
        #[cfg(feature = "cursor")]
        cursor,
        #[cfg(feature = "annotation")]
        annotation,
        #[cfg(feature = "encode")]
        encode,
        #[cfg(feature = "scroll-capture")]
        scroll_capture,
        #[cfg(feature = "obs")]
        obs,
    });
    // A1: hide every agent overlay (cursor & annotation) host-wide whenever a consent dialog opens.
    {
        let weak = Arc::downgrade(&shared);
        shared.dialog_gate.set_on_open(Arc::new(move || {
            if let Some(sh) = weak.upgrade() {
                #[cfg(feature = "cursor")]
                sh.cursor.force_hide_all();
                #[cfg(feature = "annotation")]
                sh.annotation.force_hide_all();
                let _ = &sh;
            }
        }));
    }
    let shared_for_host = shared.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    // Pre-auth deadline watcher: closes connections that have not authenticated in time and forgets
    // finished ones (their handler dropped its flag, so only this list still holds it).
    {
        let (sh, stop) = (shared.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(50));
                let now = std::time::Instant::now();
                sh.deadlines.lock().unwrap().retain(|(due, stream, flag)| {
                    if Arc::strong_count(flag) == 1 || flag.load(Ordering::SeqCst) {
                        return false; // connection ended or authenticated
                    }
                    if now >= *due {
                        let _ = stream.shutdown(std::net::Shutdown::Both);
                        return false;
                    }
                    true
                });
            }
        });
    }
    // Lease reaper: an idle client holding a capture must lose it without sending anything.
    {
        let (sh, stop) = (shared.clone(), stop.clone());
        let tick = (sh.lease / 4).clamp(Duration::from_millis(10), Duration::from_millis(500));
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                std::thread::sleep(tick);
                let now = std::time::Instant::now();
                let all: Vec<_> = sh.sessions.lock().unwrap().values().cloned().collect();
                for s in all {
                    if now > *s.lease_until.lock().unwrap() && s.writable.load(Ordering::SeqCst) {
                        stop_now(&sh, &s);
                    }
                }
                // Recording limits (provider limits, paused wall-time limit) are enforced without a client call.
                #[cfg(feature = "record")]
                sh.record.tick();
            }
        });
    }
    let socket_for_accept = socket.clone();
    let token_for_accept = token_path.clone();
    let thread = std::thread::spawn(move || {
        accept_loop(
            listener.incoming(),
            shared,
            stop2,
            socket_for_accept,
            token_for_accept,
        );
    });
    Ok(RunningHost {
        socket,
        token_path,
        hub,
        shared: shared_for_host,
        stop,
        thread: Some(thread),
        _lock: lock,
    })
}

fn accept_loop<I>(
    incoming: I,
    shared: Arc<Shared>,
    stop2: Arc<AtomicBool>,
    #[cfg_attr(not(windows), allow(unused_variables))] socket_for_accept: PathBuf,
    #[cfg_attr(not(windows), allow(unused_variables))] token_for_accept: PathBuf,
) where
    I: Iterator<Item = std::io::Result<Stream>>,
{
    for conn in incoming {
        if stop2.load(Ordering::SeqCst) {
            break;
        }
        let c = match conn {
            Ok(c) => c,
            #[cfg(windows)]
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionAborted => {
                // Terminal Windows pool listener failure (e.g. pool thread panicked or stopped):
                // stop the host immediately so endpoint/token do not outlive the listener.
                if !stop2.swap(true, Ordering::SeqCst) {
                    for st in shared.streams.lock().unwrap().values() {
                        let _ = st.shutdown(std::net::Shutdown::Both);
                    }
                    let _ = std::fs::remove_file(&socket_for_accept);
                    let _ = std::fs::remove_file(&token_for_accept);
                }
                break;
            }
            Err(_) => {
                std::thread::sleep(Duration::from_millis(10)); // e.g. EMFILE / Unix ECONNABORTED: do not spin
                continue;
            }
        };
        if shared.conns.fetch_add(1, Ordering::SeqCst) as usize >= MAX_CONNECTIONS {
            shared.conns.fetch_sub(1, Ordering::SeqCst);
            continue; // drop: over the global limit
        }
        let sh = shared.clone();
        let cid = sh.next_conn.fetch_add(1, Ordering::SeqCst);
        match c.try_clone() {
            Ok(clone) => {
                sh.streams.lock().unwrap().insert(cid, clone);
            }
            Err(_) => {
                sh.conns.fetch_sub(1, Ordering::SeqCst);
                continue; // unregistered connections could not be closed at shutdown
            }
        }
        std::thread::spawn(move || {
            // A panic must not leak the slot, stream registration, or session.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle(&sh, c)));
            sh.streams.lock().unwrap().remove(&cid);
            sh.conns.fetch_sub(1, Ordering::SeqCst);
        });
    }
}

fn reply(c: &mut Stream, id: &Value, r: Result<Value, RpcError>) -> bool {
    let body = match r {
        Ok(v) => json!({"jsonrpc":"2.0","id":id,"result":v}),
        Err(e) => json!({"jsonrpc":"2.0","id":id,"error":e.to_json()}),
    };
    let mut b = serde_json::to_vec(&body).unwrap();
    if b.len() > MAX_FRAME {
        // Say so instead of dropping the connection (caller can lower maxWidth etc.).
        let e = RpcError::new(
            ErrorCode::ResourceLimit,
            "rpc.reply",
            "reply exceeds the frame limit",
        );
        b = serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id,"error":e.to_json()})).unwrap();
    }
    wire::write_frame(c, &b).is_ok()
}

/// Close the write gate and release captures (stop is terminal for this session; the
/// generation counter is bumped by the `session.stop` handler). Idempotent; never blocks.
fn stop_now(sh: &Arc<Shared>, s: &Arc<Session>) {
    s.writable.store(false, Ordering::SeqCst);
    sh.tickets
        .lock()
        .unwrap()
        .retain(|_, entry| entry.session_id != s.id);
    #[cfg(feature = "display")]
    sh.display.forget_session(&s.id);
    s.released
        .fetch_add(sh.hub.release_session(&s.id), Ordering::SeqCst);
    for (_, d) in s.data_streams.lock().unwrap().drain(..) {
        let _ = d.shutdown(std::net::Shutdown::Both);
    }
    // The gate is closed first, so a racing record.start sees it (see RecordHost::start_recording).
    #[cfg(feature = "record")]
    sh.record.session_ended(&s.id);
    // An unexported trajectory never outlives its session.
    #[cfg(feature = "trajectory")]
    sh.traj.session_ended(&s.id);
    // Session stop, lease expiry and disconnect all end this session's hook and release a grab.
    #[cfg(any(feature = "input-hook", feature = "input-inject"))]
    sh.hook.session_ended(&s.id);
    #[cfg(feature = "cursor")]
    sh.cursor.on_session_end(&s.id);
    #[cfg(feature = "annotation")]
    sh.annotation.on_session_end(&s.id);
    #[cfg(feature = "encode")]
    sh.encode.on_session_end(&s.id);
    #[cfg(feature = "scroll-capture")]
    sh.scroll_capture.on_session_end(&s.id);
    #[cfg(feature = "obs")]
    sh.obs.on_session_end(&s.id);
}

/// A session ended: drop it and everything bound to it (snapshots and their element tokens).
fn forget_session(sh: &Shared, id: &str) {
    sh.sessions.lock().unwrap().remove(id);
    #[cfg(feature = "ui-tree")]
    sh.snapshots.forget_session(id);
    #[cfg(feature = "display")]
    sh.display.forget_session(id);
    #[cfg(feature = "record")]
    sh.record.forget_owner(id);
}

/// Lease: an expired session is stopped (same path as EOF); a live call renews it.
fn lease_tick(sh: &Arc<Shared>, session: &Option<Arc<Session>>, method: &str) {
    if let Some(s) = session {
        let now = std::time::Instant::now();
        let mut l = s.lease_until.lock().unwrap();
        if now > *l && s.writable.load(Ordering::SeqCst) {
            drop(l);
            stop_now(sh, s);
        } else if method != "host.hello" && method != "host.health" {
            *l = (now + sh.lease).min(s.hard_until);
        }
    }
}

/// The one path every request takes, whether it arrived alone or as a `batch.run` step: auth gate, stale-host
/// refusal, then the (trajectory-wrapped) dispatch. `batch.run` itself is handled here, so its steps re-enter this
/// function and cannot see anything a single call would not.
#[allow(clippy::too_many_arguments)]
fn route_request(
    sh: &Arc<Shared>,
    peer_info: &crate::peer::PeerInfo,
    method: &str,
    params: Value,
    authed: &mut bool,
    session: &mut Option<Arc<Session>>,
    challenge: &mut Option<String>,
    client_ver: &mut Option<(u32, u32)>,
    conn_key: &mut Option<String>,
    in_batch: bool,
) -> Result<Value, RpcError> {
    if !*authed && method != "host.hello" && method != "host.challenge" {
        return Err(RpcError::new(
            ErrorCode::NotAuthorized,
            "auth",
            "hello required first",
        ));
    }
    if let Some(e) = stale_host_ref(sh, method, &params) {
        // An id (or pinned hostId) of an earlier host process: refused, never silently re-bound.
        return Err(e);
    }
    if method == "batch.run" {
        return run_batch(
            sh, peer_info, params, authed, session, challenge, client_ver, conn_key,
        );
    }
    if method == "batch.script" {
        need_session(session)?;
        return monio_native_core::script::run_script(&params, BATCH_MAX_RESULT_BYTES, |m, sp| {
            lease_tick(sh, session, m);
            route_request(
                sh, peer_info, m, sp, authed, session, challenge, client_ver, conn_key, true,
            )
        });
    }
    #[cfg(feature = "trajectory")]
    let r = traj_dispatch(
        sh, peer_info, method, params, authed, session, challenge, client_ver, conn_key, in_batch,
    );
    #[cfg(not(feature = "trajectory"))]
    let r = dispatch(
        sh, peer_info, method, params, authed, session, challenge, client_ver, conn_key, in_batch,
    );
    r
}

/// Host ceiling on steps in one `batch.run` (a larger request is refused `tooManySteps`, never clamped).
pub const BATCH_MAX_STEPS: usize = 32;
/// Ceiling on the serialized step results of one batch (a quarter of the frame limit: the reply must always fit).
const BATCH_MAX_RESULT_BYTES: usize = MAX_FRAME / 4;

/// `batch.run` (G11): runs `steps` in order, each through `route_request`, i.e. EXACTLY the dispatch, grant check,
/// approver, session / ticket / element-token validation and error codes of the same call made alone. It grants
/// nothing itself and needs no capability of its own: a step the session lacks the grant for fails that step
/// with the single-call error. No nesting; connection-level methods are not batchable.
#[allow(clippy::too_many_arguments)]
fn run_batch(
    sh: &Arc<Shared>,
    peer_info: &crate::peer::PeerInfo,
    p: Value,
    authed: &mut bool,
    session: &mut Option<Arc<Session>>,
    challenge: &mut Option<String>,
    client_ver: &mut Option<(u32, u32)>,
    conn_key: &mut Option<String>,
) -> Result<Value, RpcError> {
    let bad = |m: &str| RpcError::new(ErrorCode::BadRequest, "batch.run", m.to_string());
    need_session(session)?;
    let steps = p
        .get("steps")
        .and_then(Value::as_array)
        .ok_or_else(|| bad("steps must be an array"))?;
    let stop_on_error = match p.get("stopOnError") {
        None => true,
        Some(v) => v
            .as_bool()
            .ok_or_else(|| bad("stopOnError must be a boolean"))?,
    };
    let limit = match p.get("maxSteps") {
        None => BATCH_MAX_STEPS,
        Some(v) => match v.as_u64() {
            Some(n) if n >= 1 => (n as usize).min(BATCH_MAX_STEPS),
            _ => return Err(bad("maxSteps must be a positive integer")),
        },
    };
    if steps.is_empty() {
        return Err(bad("steps is empty"));
    }
    if steps.len() > limit {
        return Err(RpcError::new(
            ErrorCode::ResourceLimit,
            "batch.run",
            format!("{} steps exceed the limit of {limit}", steps.len()),
        )
        .reason("tooManySteps"));
    }
    // Shape first: a malformed batch runs nothing.
    let mut parsed: Vec<(&str, Value)> = Vec::with_capacity(steps.len());
    for st in steps {
        let m = st
            .get("method")
            .and_then(Value::as_str)
            .ok_or_else(|| bad("every step needs a string `method`"))?;
        let sp = match st.get("params") {
            None | Some(Value::Null) => json!({}),
            Some(v) if v.is_object() => v.clone(),
            Some(_) => return Err(bad("step params must be an object")),
        };
        parsed.push((m, sp));
    }
    let mut out: Vec<Value> = Vec::with_capacity(parsed.len());
    let mut stopped_at: Option<usize> = None;
    let mut bytes = 0usize;
    for (i, (m, sp)) in parsed.into_iter().enumerate() {
        let r = if m == "batch.run" || m == "batch.script" {
            Err(RpcError::new(
                ErrorCode::BadRequest,
                "batch.run",
                "a batch cannot contain a batch",
            )
            .reason("nestedBatch"))
        } else if matches!(m, "host.hello" | "host.challenge" | "session.stop") {
            Err(RpcError::new(
                ErrorCode::BadRequest,
                "batch.run",
                "connection-level methods cannot be batched",
            )
            .reason("notBatchable"))
        } else {
            lease_tick(sh, session, m);
            route_request(
                sh, peer_info, m, sp, authed, session, challenge, client_ver, conn_key, true,
            )
        };
        let mut entry = match r {
            Ok(v) => json!({"ok": true, "result": v}),
            Err(e) => json!({"ok": false, "error": e}),
        };
        bytes += serde_json::to_vec(&entry).map(|b| b.len()).unwrap_or(0);
        let failed = entry["ok"] == json!(false);
        if bytes > BATCH_MAX_RESULT_BYTES {
            // The step ran; its result is dropped because the reply would not fit. Always ends the batch.
            let e = RpcError::new(
                ErrorCode::ResourceLimit,
                "batch.run",
                "batch results exceed the size limit",
            )
            .reason("batchResultTooLarge")
            .effect("unknown");
            entry = json!({"ok": false, "error": e});
            stopped_at = Some(i);
            out.push(entry);
            break;
        }
        out.push(entry);
        if failed && stop_on_error {
            stopped_at = Some(i);
            break;
        }
    }
    Ok(json!({"steps": out, "stoppedAt": stopped_at, "stopOnError": stop_on_error}))
}

struct Req {
    id: Value,
    method: String,
    params: Value,
}

fn handle(sh: &Arc<Shared>, mut c: Stream) {
    // One absolute deadline covers admission and hello.
    let due = std::time::Instant::now() + sh.preauth;
    if !transport::admit(&mut c, due) {
        return;
    }
    // A3: sample peer credentials once, enforce both operator requirement and host anchor on that
    // single guest object, and derive peer_info from the same sample.
    let Some(peer_info) =
        crate::peer::inspect_and_authorize(&c, sh.peer_requirement.as_deref(), &sh.peer_anchor)
    else {
        return; // not the signed embedder we were told to serve
    };
    let peer_info_reader = peer_info.clone();
    let _ = c.set_write_timeout(Some(Duration::from_secs(5))); // a non-reader cannot pin us
    let slot: Arc<Mutex<Option<Arc<Session>>>> = Arc::new(Mutex::new(None));
    let authed_flag = Arc::new(AtomicBool::new(false));
    if let Ok(c2) = c.try_clone() {
        // Total (not per-read) deadline for hello, so a byte-per-9s client cannot hold a slot.
        // One watcher thread serves every connection (no thread per connection).
        sh.deadlines
            .lock()
            .unwrap()
            .push((due, c2, authed_flag.clone()));
    }
    // Reader thread: parses requests and handles session.stop OUT OF BAND, so a stop
    // is never queued behind a blocked read on this connection.
    let (tx, rx) = std::sync::mpsc::sync_channel::<Req>(16);
    let reader = c.try_clone().ok().map(|mut rc| {
        let (slot, sh, flag) = (slot.clone(), sh.clone(), authed_flag.clone());
        std::thread::spawn(move || {
            while let Ok(Some(frame)) = wire::read_frame(&mut rc) {
                let Ok(req) = serde_json::from_slice::<Value>(&frame) else {
                    break;
                };
                let (Some(method), Some(id)) = (
                    req.get("method").and_then(Value::as_str).map(String::from),
                    req.get("id")
                        .cloned()
                        .filter(|i| i.is_string() || i.is_number()),
                ) else {
                    break;
                };
                if req.get("jsonrpc") != Some(&json!("2.0"))
                    || id.to_string().len() > MAX_ID_LEN + 2
                {
                    break;
                }
                if method == "data.attach" && !flag.load(Ordering::SeqCst) {
                    // This connection becomes a data connection: the reader thread serves it to the end.
                    let params = req.get("params").cloned().unwrap_or(json!({}));
                    serve_data(&sh, &mut rc, &id, &params, &flag, &peer_info_reader);
                    break;
                }
                if method == "session.stop" {
                    let s = slot.lock().unwrap().clone();
                    if let Some(s) = s {
                        stop_now(&sh, &s);
                    }
                }
                let params = req.get("params").cloned().unwrap_or(json!({}));
                if tx.send(Req { id, method, params }).is_err() {
                    break;
                }
            }
        })
    });
    let mut authed = false;
    let mut challenge: Option<String> = None; // outstanding server nonce, single use
    let mut client_ver: Option<(u32, u32)> = None; // protocol version the client declared at hello
    let mut conn_key: Option<String> = None; // derived once at first successful challenge hello
    let mut session: Option<Arc<Session>> = None;
    while let Ok(req) = rx.recv() {
        lease_tick(sh, &session, &req.method);
        let res = route_request(
            sh,
            &peer_info,
            &req.method,
            req.params,
            &mut authed,
            &mut session,
            &mut challenge,
            &mut client_ver,
            &mut conn_key,
            false,
        );
        authed_flag.store(authed, Ordering::SeqCst);
        *slot.lock().unwrap() = session.clone();
        let fatal = !authed && req.method != "host.challenge"; // a failed hello closes the connection
        if !reply(&mut c, &req.id, res) || fatal {
            break;
        }
    }
    // EOF, protocol error, or stop: the control connection owns the session.
    let _ = c.shutdown(std::net::Shutdown::Both);
    drop(rx);
    if let Some(r) = reader {
        let _ = r.join();
    }
    if let Some(s) = slot.lock().unwrap().take().or(session) {
        stop_now(sh, &s);
        forget_session(sh, &s.id);
    }
}

fn single_peer_matches(
    owner_pid: Option<i32>,
    owner_pid_version: Option<i32>,
    peer: &crate::peer::PeerInfo,
) -> bool {
    match (owner_pid, peer.pid) {
        (Some(op), Some(cp)) => op == cp && owner_pid_version == peer.pid_version,
        _ => false,
    }
}

fn require_data_channel_ready(
    s: &Session,
    peer_info: &crate::peer::PeerInfo,
    method: &str,
) -> Result<(), RpcError> {
    if s.client_version < (0, 3) {
        return Err(RpcError::new(
            ErrorCode::Unsupported,
            method,
            "data channels require client protocol 0.3 or newer",
        )
        .reason("versionMismatch")
        .next("upgrade"));
    }
    if s.conn_key.is_none() {
        return Err(RpcError::new(
            ErrorCode::NotAuthorized,
            method,
            "data channels require challenge handshake authentication",
        )
        .reason("challengeRequired"));
    }
    if peer_info.pid.is_none() {
        return Err(RpcError::new(
            ErrorCode::NotAuthorized,
            method,
            "unable to verify peer process id for data channel ticket",
        )
        .reason("peerIdentityUnavailable"));
    }
    Ok(())
}

fn check_ticket_quota(
    tickets: &mut HashMap<String, TicketEntry>,
    session_id: &str,
    now: std::time::Instant,
    method: &str,
) -> Result<(), RpcError> {
    tickets.retain(|_, v| v.expires_at > now);
    if tickets.len() >= MAX_TICKETS
        || tickets
            .values()
            .filter(|v| v.session_id == session_id)
            .count()
            >= MAX_TICKETS_PER_SESSION
    {
        return Err(RpcError::new(
            ErrorCode::ResourceLimit,
            method,
            "too many outstanding tickets",
        ));
    }
    Ok(())
}

/// Data connection: a JSON header frame, then raw bytes or snapshot chunks per request.
fn serve_data(
    sh: &Arc<Shared>,
    c: &mut Stream,
    id: &Value,
    p: &Value,
    authed: &AtomicBool,
    accept_peer_info: &crate::peer::PeerInfo,
) {
    let fail = |c: &mut Stream, e: RpcError| {
        let _ = wire::write_frame(
            c,
            &serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id,"error":e.to_json()})).unwrap(),
        );
    };
    let bad = || RpcError::new(ErrorCode::NotAuthorized, "data.attach", "bad ticket");
    let invalid_proof = || {
        RpcError::new(
            ErrorCode::NotAuthorized,
            "data.attach",
            "missing or invalid data channel proof",
        )
        .reason("invalidProof")
        .next("upgrade")
    };
    let Some(ticket) = p.get("ticket").and_then(Value::as_str) else {
        return fail(c, bad());
    };
    // A ticket an earlier host process minted: say so (typed), never a generic "bad ticket".
    if let Some(e) = stale_host_ref(sh, "data.attach", p) {
        return fail(c, e);
    }
    // Validate ticket/session FIRST so garbage tickets skip the second peer sample (P3-6), then
    // validate peer binding (pid/pidversion-only read), kind, resource id, and connKey proof
    // BEFORE atomically consuming a valid ticket so an unauthorized caller cannot burn or hijack
    // another process's ticket.
    let (entry, s) = {
        let mut tickets = sh.tickets.lock().unwrap();
        let now = std::time::Instant::now();
        let Some(peek) = tickets.get(ticket).filter(|e| e.expires_at > now) else {
            return fail(c, bad());
        };
        let Some(sess) = sh.sessions.lock().unwrap().get(&peek.session_id).cloned() else {
            return fail(c, bad());
        };
        if !sess.writable.load(Ordering::SeqCst) {
            return fail(
                c,
                RpcError::new(ErrorCode::Stopped, "data.attach", "session stopped"),
            );
        }
        // F1/N2/P3-6: second lightweight peer sample (pid + pid_version only, no code-object/path lookup)
        // AFTER reading the data.attach frame so the frame writer is reflected in macOS LOCAL_PEERTOKEN.
        // Both samples must match the ticket owner; connKey below is the cryptographic binding that holds
        // even against a polling confused deputy.
        let attach_peer_info = crate::peer::peer_pid_info(c);
        let pid_ok = single_peer_matches(peek.owner_pid, peek.owner_pid_version, accept_peer_info)
            && single_peer_matches(peek.owner_pid, peek.owner_pid_version, &attach_peer_info);
        if !pid_ok {
            return fail(
                c,
                RpcError::new(
                    ErrorCode::NotAuthorized,
                    "data.attach",
                    "ticket belongs to a different peer process",
                )
                .reason("peerMismatch"),
            );
        }
        let Some(conn_key) = sess.conn_key.as_deref() else {
            return fail(c, invalid_proof());
        };
        let got_kind = p.get("kind").and_then(Value::as_str);
        let got_proof = p.get("proof").and_then(Value::as_str).unwrap_or("");
        let proof_ok = match &peek.kind {
            TicketKind::Capture { subscription_id } => {
                got_kind == Some("capture")
                    && p.get("subscription").and_then(Value::as_str)
                        == Some(subscription_id.as_str())
                    && ct_eq(
                        got_proof,
                        &proof(conn_key, "capture", &[subscription_id.as_str(), ticket]),
                    )
            }
            #[cfg(feature = "audio")]
            TicketKind::Audio { subscription_id } => {
                got_kind == Some("audio")
                    && p.get("subscription").and_then(Value::as_str)
                        == Some(subscription_id.as_str())
                    && ct_eq(
                        got_proof,
                        &proof(conn_key, "audio", &[subscription_id.as_str(), ticket]),
                    )
            }
            #[cfg(feature = "display")]
            TicketKind::Snapshot { snapshot_id } => {
                got_kind == Some("snapshot")
                    && p.get("snapshotId").and_then(Value::as_str) == Some(snapshot_id.as_str())
                    && ct_eq(
                        got_proof,
                        &proof(conn_key, "snapshot", &[snapshot_id.as_str(), ticket]),
                    )
            }
        };
        if !proof_ok {
            // F21: uniform error for kind, resource-id, and proof mismatches to avoid an oracle.
            return fail(c, invalid_proof());
        }
        let consumed = tickets.remove(ticket).unwrap();
        (consumed, sess)
    };
    let (cap_sub_id, aud_sub_id): (Option<String>, Option<String>) = match &entry.kind {
        TicketKind::Capture { subscription_id } => (Some(subscription_id.clone()), None),
        #[cfg(feature = "audio")]
        TicketKind::Audio { subscription_id } => (None, Some(subscription_id.clone())),
        #[cfg(feature = "display")]
        TicketKind::Snapshot { .. } => (None, None),
    };
    #[cfg(not(feature = "audio"))]
    let _ = aud_sub_id;
    #[cfg(feature = "display")]
    let snap_id = match &entry.kind {
        TicketKind::Snapshot { snapshot_id } => Some(snapshot_id.clone()),
        TicketKind::Capture { .. } => None,
        #[cfg(feature = "audio")]
        TicketKind::Audio { .. } => None,
    };
    let sub = cap_sub_id.as_deref().and_then(|id| sh.hub.subscription(id));
    #[cfg(feature = "audio")]
    let asub = aud_sub_id.as_deref().and_then(|id| sh.hub.audio.get(id));
    #[cfg(feature = "audio")]
    let unbound_sub =
        (cap_sub_id.is_some() && sub.is_none()) || (aud_sub_id.is_some() && asub.is_none());
    #[cfg(not(feature = "audio"))]
    let unbound_sub = cap_sub_id.is_some() && sub.is_none();
    if unbound_sub {
        return fail(c, bad());
    }
    if !s.writable.load(Ordering::SeqCst) {
        return fail(
            c,
            RpcError::new(ErrorCode::Stopped, "data.attach", "session stopped"),
        );
    }
    // Register for stop-time shutdown BEFORE confirming, then re-check, so a stop cannot slip between.
    let my_id = sh.next_conn.fetch_add(1, Ordering::SeqCst);
    {
        let mut ds = s.data_streams.lock().unwrap();
        if ds.len() >= MAX_DATA_PER_SESSION {
            drop(ds);
            return fail(
                c,
                RpcError::new(
                    ErrorCode::ResourceLimit,
                    "data.attach",
                    "too many data channels",
                ),
            );
        }
        match c.try_clone() {
            Ok(cl) => ds.push((my_id, cl)),
            Err(_) => return,
        }
    }
    // Always forget our own registration when this connection ends (no fd kept until session stop).
    struct Forget<'a>(&'a Session, u64);
    impl Drop for Forget<'_> {
        fn drop(&mut self) {
            self.0
                .data_streams
                .lock()
                .unwrap()
                .retain(|(i, _)| *i != self.1);
        }
    }
    let _forget = Forget(&s, my_id);
    if !s.writable.load(Ordering::SeqCst) {
        return fail(
            c,
            RpcError::new(ErrorCode::Stopped, "data.attach", "session stopped"),
        );
    }
    authed.store(true, Ordering::SeqCst); // cancels the pre-auth deadline
    #[cfg(feature = "display")]
    let attach_res = if let Some(sid) = &snap_id {
        json!({"ok": true, "kind": "snapshot", "snapshotId": sid})
    } else {
        json!({"ok": true})
    };
    #[cfg(not(feature = "display"))]
    let attach_res = json!({"ok": true});
    if !wire::write_frame(
        c,
        &serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id,"result":attach_res})).unwrap(),
    )
    .is_ok()
    {
        return;
    }
    while let Ok(Some(frame)) = wire::read_frame(c) {
        let Ok(req) = serde_json::from_slice::<Value>(&frame) else {
            return;
        };
        let rid = req.get("id").cloned().unwrap_or(Value::Null);
        let rp = req.get("params").cloned().unwrap_or(json!({}));
        let rmethod = req.get("method").and_then(Value::as_str).unwrap_or("");
        // Keep the control session's lease alive while it is being read through the data channel.
        {
            let mut l = s.lease_until.lock().unwrap();
            *l = (std::time::Instant::now() + sh.lease).min(s.hard_until);
        }
        #[cfg(feature = "display")]
        if let Some(sid) = &snap_id {
            if rmethod != "data.readSnapshot" {
                let e = RpcError::new(
                    ErrorCode::BadRequest,
                    "data.read",
                    "this data channel is bound to a snapshot",
                );
                let _ = wire::write_frame(
                    c,
                    &serde_json::to_vec(&json!({"jsonrpc":"2.0","id":rid,"error":e.to_json()}))
                        .unwrap(),
                );
                return;
            }
            let Some(transfer) = sh.display.take_snapshot(&s.id, sid) else {
                let e = RpcError::new(
                    ErrorCode::NotFound,
                    "data.readSnapshot",
                    "snapshot expired, released, or already read",
                );
                let _ = wire::write_frame(
                    c,
                    &serde_json::to_vec(&json!({"jsonrpc":"2.0","id":rid,"error":e.to_json()}))
                        .unwrap(),
                );
                return;
            };
            let chunk_size = monio_native_core::display::SNAPSHOT_CHUNK_BYTES;
            let hdr = json!({
                "jsonrpc": "2.0",
                "id": rid,
                "result": {
                    "snapshotId": transfer.snapshot_id,
                    "length": transfer.buffer.bytes.len(),
                    "width": transfer.buffer.width,
                    "height": transfer.buffer.height,
                    "stride": transfer.buffer.stride,
                    "encoding": transfer.buffer.encoding.name(),
                    "colorSpace": transfer.buffer.color_space,
                    "capturedAtMonotonicNs": transfer.buffer.captured_at_monotonic_ns.to_string(),
                    "chunkSize": chunk_size,
                    "sha256": transfer.sha256,
                }
            });
            let _ = c.set_write_timeout(Some(Duration::from_secs(5)));
            if wire::write_frame(c, &serde_json::to_vec(&hdr).unwrap()).is_err() {
                return;
            }
            let total = transfer.buffer.bytes.len();
            let mut offset = 0usize;
            while offset < total {
                if !s.writable.load(Ordering::SeqCst) {
                    return;
                }
                let end = (offset + chunk_size).min(total);
                let slice = &transfer.buffer.bytes[offset..end];
                let count = slice.len() as u32;
                if std::io::Write::write_all(c, &(offset as u64).to_be_bytes()).is_err()
                    || std::io::Write::write_all(c, &count.to_be_bytes()).is_err()
                    || std::io::Write::write_all(c, slice).is_err()
                {
                    return;
                }
                offset = end;
            }
            if !s.writable.load(Ordering::SeqCst) {
                return;
            }
            // Terminal end frame: offset = total length, count = 0.
            if std::io::Write::write_all(c, &(total as u64).to_be_bytes()).is_err()
                || std::io::Write::write_all(c, &0u32.to_be_bytes()).is_err()
                || std::io::Write::flush(c).is_err()
            {
                return;
            }
            drop(transfer);
            return;
        }
        if rmethod == "data.readSnapshot" {
            let e = RpcError::new(
                ErrorCode::BadRequest,
                "data.readSnapshot",
                "this data channel is not bound to a snapshot",
            );
            let _ = wire::write_frame(
                c,
                &serde_json::to_vec(&json!({"jsonrpc":"2.0","id":rid,"error":e.to_json()}))
                    .unwrap(),
            );
            return;
        }
        #[cfg(feature = "audio")]
        {
            if rmethod == "data.readAudio" {
                // Audio is a FIFO, never latest-wins; a ticket for pictures cannot read audio and vice versa.
                let r = match &asub {
                    Some(a) => {
                        audio_read_checked(sh, &s, a, rp.get("timeoutMs").and_then(Value::as_u64))
                    }
                    None => Err(RpcError::new(
                        ErrorCode::BadRequest,
                        "data.readAudio",
                        "this data channel is not bound to an audio subscription",
                    )),
                };
                let sent = match r {
                    Ok((meta, pl)) => {
                        let h =
                            json!({"jsonrpc":"2.0","id":rid,"result":{"meta":meta,"len":pl.len()}});
                        wire::write_frame(c, &serde_json::to_vec(&h).unwrap()).is_ok()
                            && std::io::Write::write_all(c, &pl).is_ok()
                    }
                    Err(e) => wire::write_frame(
                        c,
                        &serde_json::to_vec(&json!({"jsonrpc":"2.0","id":rid,"error":e.to_json()}))
                            .unwrap(),
                    )
                    .is_ok(),
                };
                if !sent || !s.writable.load(Ordering::SeqCst) {
                    return;
                }
                continue;
            }
        }
        let Some(sub) = &sub else {
            let e = RpcError::new(
                ErrorCode::BadRequest,
                "data.read",
                "this data channel is not bound to a capture subscription",
            );
            if wire::write_frame(
                c,
                &serde_json::to_vec(&json!({"jsonrpc":"2.0","id":rid,"error":e.to_json()}))
                    .unwrap(),
            )
            .is_err()
            {
                return;
            }
            continue;
        };
        let r = read_checked(
            sh,
            &s,
            sub,
            rp.get("latest").and_then(Value::as_bool).unwrap_or(false),
            rp.get("timeoutMs").and_then(Value::as_u64),
            rp.get("maxAgeMs").and_then(Value::as_u64),
        );
        let sent = match r {
            Ok((meta, pl)) if pl.len() <= MAX_DATA_FRAME => {
                let h = json!({"jsonrpc":"2.0","id":rid,"result":{"meta":meta,"len":pl.len()}});
                let ok = wire::write_frame(c, &serde_json::to_vec(&h).unwrap()).is_ok();
                ok && std::io::Write::write_all(c, &pl).is_ok()
            }
            Ok(_) => wire::write_frame(
                c,
                &serde_json::to_vec(&json!({"jsonrpc":"2.0","id":rid,"error":
                    RpcError::new(ErrorCode::ResourceLimit, "data.read", "frame exceeds the data-channel cap").to_json()}))
                .unwrap(),
            )
            .is_ok(),
            Err(e) => wire::write_frame(
                c,
                &serde_json::to_vec(&json!({"jsonrpc":"2.0","id":rid,"error":e.to_json()})).unwrap(),
            )
            .is_ok(),
        };
        if !sent || !s.writable.load(Ordering::SeqCst) {
            return;
        }
    }
}

/// Shared by `capture.next|latest` (base64 on the control channel) and the data channel (raw bytes).
/// Order matters: stop wins, the source is re-resolved before and after any wait, age is stamped last.
fn read_checked(
    sh: &Arc<Shared>,
    s: &Arc<Session>,
    sub: &monio_native_core::capture::Subscription,
    latest: bool,
    timeout_ms: Option<u64>,
    max_age_ms: Option<u64>,
) -> Result<(FrameMeta, Arc<[u8]>), RpcError> {
    let stopped = || RpcError::new(ErrorCode::Stopped, "capture.read", "session stopped");
    if !s.writable.load(Ordering::SeqCst) {
        return Err(stopped());
    }
    // Re-validate the source at read time: closed or replaced => stale, no pixels.
    sh.hub.resolve(&s.id, sub.target())?;
    let frame = if latest {
        sub.latest().map(|(m, pl)| (m, pl, 0))
    } else {
        sub.take(Duration::from_millis(
            timeout_ms.unwrap_or(1000).min(10_000),
        ))
    };
    // Stop wins over everything else (it also purges this session's refs).
    if !s.writable.load(Ordering::SeqCst) {
        return Err(stopped());
    }
    // Re-check after any wait: a frame that raced a close/replace is not returned.
    sh.hub.resolve(&s.id, sub.target())?;
    let (mut meta, pl, dropped) = frame.ok_or_else(|| {
        RpcError::new(ErrorCode::FreshUnavailable, "capture.read", "no frame yet").retryable()
    })?;
    meta.dropped_before = dropped;
    let born: u64 = meta.capture_monotonic_ns.parse().unwrap_or(0);
    meta.age_ms = monio_native_core::capture::now_ns().saturating_sub(born) / 1_000_000;
    // A frame is only "live" while recent; a heartbeat or old cache is never presented as fresh.
    meta.status = if meta.age_ms > STALE_AFTER_MS {
        "stale".into()
    } else {
        "live".into()
    };
    if let Some(max) = max_age_ms
        && meta.age_ms > max
    {
        return Err(RpcError::new(
            ErrorCode::StaleFrame,
            "capture.read",
            "newest frame is older than maxAgeMs",
        )
        .retryable());
    }
    Ok((meta, pl))
}

#[cfg(feature = "audio")]
/// Next audio chunk of this subscriber's FIFO (waits up to `timeout_ms`, max 10 s). Stop wins.
#[cfg_attr(windows, allow(dead_code))]
fn audio_read_checked(
    sh: &Arc<Shared>,
    s: &Arc<Session>,
    sub: &monio_native_core::audio::AudioSubscription,
    timeout_ms: Option<u64>,
) -> Result<(monio_native_core::audio::AudioMeta, Vec<u8>), RpcError> {
    use monio_native_core::audio::{AUDIO_FORMAT, AudioMeta};
    let stopped = || RpcError::new(ErrorCode::Stopped, "audio.read", "session stopped");
    if !s.writable.load(Ordering::SeqCst) {
        return Err(stopped());
    }
    let got = sub.take(Duration::from_millis(
        timeout_ms.unwrap_or(1000).min(10_000),
    ));
    if !s.writable.load(Ordering::SeqCst) {
        return Err(stopped());
    }
    let Some((c, dropped)) = got else {
        return Err(if sub.is_closed() {
            RpcError::new(ErrorCode::NotFound, "audio.read", "subscription ended")
        } else {
            RpcError::new(ErrorCode::FreshUnavailable, "audio.read", "no audio yet").retryable()
        });
    };
    let age_ms = monio_native_core::capture::now_ns().saturating_sub(c.pts_ns) / 1_000_000;
    Ok((
        AudioMeta {
            host_epoch: sh.hub.host_epoch.clone(),
            seq: c.seq,
            pts_ns: c.pts_ns.to_string(),
            sample_rate: c.sample_rate,
            channels: c.channels,
            frames: c.frames,
            dropped_before: dropped,
            age_ms,
            format: AUDIO_FORMAT.into(),
        },
        c.payload,
    ))
}

fn require(s: &Session, cap: &str, stage: &str) -> Result<(), RpcError> {
    if s.caps.contains(cap) {
        return Ok(());
    }
    Err(RpcError::new(
        ErrorCode::NotAuthorized,
        stage,
        format!("capability {cap} was not granted to this session"),
    )
    .next("session.open"))
}

fn need_session(s: &Option<Arc<Session>>) -> Result<Arc<Session>, RpcError> {
    s.clone().ok_or_else(|| {
        RpcError::new(ErrorCode::NotAuthorized, "session", "session.open required")
            .next("session.open")
    })
}
/// Read-only per-capability permission check that routes `screen.display.read` to the display
/// backend (or explicit `unsupported` when not compiled in / unavailable) instead of asking the
/// window-capture helper, which does not own the display capability.
fn capability_permission(sh: &Shared, cap: &str) -> monio_native_core::permissions::Status {
    if cap == "screen.display.read" {
        #[cfg(feature = "display")]
        {
            return sh
                .display
                .permission_status()
                .unwrap_or_else(|| sh.probe.check(cap));
        }
        #[cfg(not(feature = "display"))]
        {
            return monio_native_core::permissions::Status {
                capability: cap.into(),
                supported: false,
                state: monio_native_core::permissions::State::Unsupported,
                evidence: monio_native_core::permissions::Evidence::Inferred,
                owner: None,
                can_request: false,
                next_actions: vec![],
            };
        }
    }
    sh.hub
        .provider_permission(cap)
        .unwrap_or_else(|| sh.probe.check(cap))
}

/// G12 report from the host's own read-only probes (helper preflight or the configured probe). Never prompts.
fn permissions_report(sh: &Shared) -> monio_native_core::permissions_guide::PermissionsReport {
    use monio_native_core::permissions::State;
    use monio_native_core::permissions_guide::{
        AttributionContext, GrantState, OsPermission, OsPermissionReader, Platform, Reading,
        build_report,
    };
    struct HostReader<'a>(&'a Shared);
    impl OsPermissionReader for HostReader<'_> {
        fn read(&self, group: &str, _p: OsPermission) -> Reading {
            let cap = monio_native_core::registry::GROUPS
                .iter()
                .find(|g| g.id == group)
                .and_then(|g| g.capabilities.first())
                .copied()
                .unwrap_or("");
            if cap == "screen.display.read" {
                #[cfg(feature = "display")]
                if let Some(reading) = self.0.display.permission_reading() {
                    return reading;
                }
                #[cfg(not(feature = "display"))]
                return Reading {
                    state: GrantState::Unsupported,
                    evidence: monio_native_core::permissions::Evidence::Inferred,
                    source: "monio-host display notCompiledIn".into(),
                };
            }
            let st = self
                .0
                .hub
                .provider_permission(cap)
                .unwrap_or_else(|| self.0.probe.check(cap));
            Reading {
                state: match st.state {
                    State::Granted => GrantState::Granted,
                    State::Denied => GrantState::Denied,
                    State::NotDetermined => GrantState::NotDetermined,
                    State::Unknown => GrantState::Unknown,
                    State::Unsupported => GrantState::Unsupported,
                },
                evidence: st.evidence,
                source: format!("monio-host permissions.check({cap})"),
            }
        }
    }
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "monio-host".into());
    let ctx = AttributionContext {
        measured_by: format!("monio-host {exe}"),
        paths: [("monio-host".to_string(), exe)].into_iter().collect(),
        responsible_bundle_id: std::env::var("__CFBundleIdentifier")
            .ok()
            .filter(|b| !b.is_empty() && b.len() <= 255),
    };
    build_report(Platform::current(), &HostReader(sh), &ctx)
}

fn param<'a>(p: &'a Value, k: &str) -> Result<&'a str, RpcError> {
    p.get(k).and_then(Value::as_str).ok_or_else(|| {
        RpcError::new(
            ErrorCode::BadRequest,
            "params",
            format!("missing string `{k}`"),
        )
    })
}
#[allow(clippy::too_many_arguments)]
/// Pre-gate eligibility check for dynamic per-target approval (P2-1, P3-8).
/// Runs strictly BEFORE probing host paths/PIDs and BEFORE arming `DialogGate`, so refused
/// requests never hide overlays, never trigger `consentDialogActive`, and never queue.
#[cfg_attr(not(any(feature = "window", feature = "display")), allow(dead_code))]
fn reserve_target_prompt(
    sh: &Shared,
    stage: &'static str,
    deny_msg: &'static str,
    peer: &crate::peer::PeerInfo,
    session_id: &str,
    client_label: &str,
    in_batch: bool,
) -> Result<(), RpcError> {
    if in_batch {
        return Err(RpcError::new(
            ErrorCode::ConsentNeeded,
            stage,
            "interactive target approval cannot run inside a batch",
        )
        .reason("notBatchable")
        .next("showHostConsent"));
    }
    if sh.target_policy.is_none() {
        return Err(
            RpcError::new(ErrorCode::ConsentNeeded, stage, deny_msg).next("showHostConsent")
        );
    }
    if !sh
        .limiter
        .allow_target_prompt(peer, session_id, client_label)
    {
        return Err(
            RpcError::new(ErrorCode::ConsentNeeded, stage, deny_msg).next("showHostConsent")
        );
    }
    Ok(())
}

/// Acquire the shared `DialogGate` and run the already-reserved `target_policy` closure (P2-1, P3-1).
/// `DrainTimeout` fails closed with retryable `Busy` + `consentDialogActive` and starts NO cooldown;
/// `QueueFull` returns `ConsentNeeded` and starts NO cooldown.
#[cfg_attr(not(any(feature = "window", feature = "display")), allow(dead_code))]
fn prompt_reserved_subject(
    sh: &Shared,
    stage: &'static str,
    deny_msg: &'static str,
    req: crate::approval::TargetApprovalRequest<'_>,
) -> Result<(), RpcError> {
    let Some(pol) = &sh.target_policy else {
        return Err(
            RpcError::new(ErrorCode::ConsentNeeded, stage, deny_msg).next("showHostConsent")
        );
    };
    let _dialog = match sh.dialog_gate.try_acquire_dialog() {
        crate::approval::DialogAcquire::Acquired(g) => g,
        crate::approval::DialogAcquire::QueueFull => {
            return Err(
                RpcError::new(ErrorCode::ConsentNeeded, stage, deny_msg).next("showHostConsent")
            );
        }
        crate::approval::DialogAcquire::DrainTimeout => {
            return Err(crate::approval::consent_dialog_active_error(stage));
        }
    };
    let allow =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| pol(&req))).unwrap_or(false);
    if allow {
        Ok(())
    } else {
        sh.limiter.record_target_denial(req.peer, req.client_label);
        Err(RpcError::new(ErrorCode::ConsentNeeded, stage, deny_msg).next("showHostConsent"))
    }
}

#[allow(clippy::too_many_arguments)]
fn dispatch(
    sh: &Arc<Shared>,
    peer_info: &crate::peer::PeerInfo,
    method: &str,
    p: Value,
    authed: &mut bool,
    session: &mut Option<Arc<Session>>,
    challenge: &mut Option<String>,
    client_ver: &mut Option<(u32, u32)>,
    conn_key: &mut Option<String>,
    in_batch: bool,
) -> Result<Value, RpcError> {
    let _ = in_batch;
    match method {
        "host.challenge" => {
            if *authed {
                return Err(RpcError::new(
                    ErrorCode::BadRequest,
                    "challenge",
                    "already authenticated",
                ));
            }
            let n = random_hex(32);
            *challenge = Some(n.clone());
            Ok(json!({"serverNonce": n}))
        }
        "host.hello" => {
            if *authed {
                // A6.5: connKey and declared version are set once per connection and immutable.
                return Err(RpcError::new(
                    ErrorCode::BadRequest,
                    "hello",
                    "already authenticated",
                ));
            }
            let h: Hello = serde_json::from_value(p)
                .map_err(|e| RpcError::new(ErrorCode::BadRequest, "hello", e.to_string()))?;
            let mut host_proof = None;
            let mut derived_conn_key = None;
            let bad = || RpcError::new(ErrorCode::NotAuthorized, "hello", "bad credentials");
            match (&h.proof, &h.client_nonce) {
                (Some(pr), Some(cn)) => {
                    // The server nonce is single use: a replayed hello finds none.
                    let sn = challenge.take().ok_or_else(bad)?;
                    let want = monio_native_core::protocol::proof(
                        &sh.token,
                        "client",
                        &[&sn, cn, &h.client_name],
                    );
                    if !ct_eq(pr, &want) {
                        return Err(bad());
                    }
                    derived_conn_key = Some(monio_native_core::protocol::proof(
                        &sh.token,
                        "conn",
                        &[&sn, cn],
                    ));
                    host_proof = Some(monio_native_core::protocol::proof(
                        &sh.token,
                        "host",
                        &[cn, &sn, &sh.hub.host_epoch],
                    ));
                }
                _ if sh.require_challenge || !ct_eq(&h.token, &sh.token) => return Err(bad()),
                _ => {}
            }
            if h.major != PROTOCOL_MAJOR {
                return Err(RpcError::new(
                    ErrorCode::VersionMismatch,
                    "hello",
                    format!("host speaks major {PROTOCOL_MAJOR}"),
                )
                .reason("versionMismatch")
                .next("upgrade"));
            }
            *authed = true;
            *client_ver = Some((h.major, h.minor));
            *conn_key = derived_conn_key;
            let (name, sim) = sh.hub.provider_name();
            Ok(serde_json::to_value(HelloResult {
                major: PROTOCOL_MAJOR,
                minor: PROTOCOL_MINOR.min(h.minor),
                host_epoch: sh.hub.host_epoch.clone(),
                host_proof,
                features: {
                    #[allow(unused_mut)]
                    let mut f = vec![
                        format!("capture.{name}{}", if sim { ".simulated" } else { "" }),
                        DATA_CONN_KEY_FEATURE.into(),
                    ];
                    #[cfg(feature = "audio")]
                    if sh.hub.provider_supports_audio() {
                        f.push(format!(
                            "audio.system{}",
                            if sim { ".simulated" } else { "" }
                        ));
                    }
                    #[cfg(feature = "display")]
                    f.push(DISPLAY_SNAPSHOT_FEATURE.into());
                    f
                },
                limits: Limits {
                    max_frame_bytes: MAX_FRAME,
                    max_subscriptions_per_session: MAX_SUBS,
                    max_in_flight_reads: 1,
                },
                host_id: Some(sh.hub.host_epoch.clone()),
                protocol_version: Some(version_string((PROTOCOL_MAJOR, PROTOCOL_MINOR))),
                min_client_version: Some(version_string(MIN_CLIENT_VERSION)),
            })
            .unwrap())
        }
        "host.health" => {
            Ok(json!({"ok": true, "hostEpoch": sh.hub.host_epoch, "hostId": sh.hub.host_epoch}))
        }
        "host.describe" => Ok(describe(sh)),
        "session.open" => {
            if session.is_some() {
                return Err(RpcError::new(
                    ErrorCode::Busy,
                    "session.open",
                    "connection already has a session",
                ));
            }
            use monio_native_core::permissions::CAPABILITIES;
            // Version negotiation BEFORE any capability is looked at: a refused client is granted nothing.
            let ver = negotiate_version(&p, *client_ver)?;
            let newer_client = ver.1 > PROTOCOL_MINOR;
            // Always-available (no OS permission): enumerating and choosing targets.
            let allowed = |c: &str| {
                matches!(c, "metadata.list" | "target.select")
                    || sh.host_caps.iter().any(|g| g == c)
            };
            let requested: Vec<String> = match p.get("request") {
                None => vec!["metadata.list".into(), "target.select".into()],
                Some(v) => serde_json::from_value(v.clone()).map_err(|_| {
                    RpcError::new(
                        ErrorCode::BadRequest,
                        "session.open",
                        "request must be a string array",
                    )
                })?,
            };
            // A client of a NEWER minor may ask for capabilities this host does not know: they are denied (reason
            // `unknownCapability`), never granted. For any other client an unknown name refuses the whole open.
            let (requested, unknown): (Vec<String>, Vec<String>) = requested
                .into_iter()
                .partition(|c| CAPABILITIES.contains(&c.as_str()));
            if requested.len() + unknown.len() > 32
                || (!unknown.is_empty() && !newer_client)
                || unknown
                    .iter()
                    .any(|c| c.len() > 64 || c.chars().any(|ch| ch.is_control()))
            {
                return Err(RpcError::new(
                    ErrorCode::BadRequest,
                    "session.open",
                    "unknown capability",
                ));
            }
            // Additive: why each denied capability was denied (notCompiledIn, backendUnavailable, notGranted, policy, foregroundModeUnsupported).
            let mut reasons = serde_json::Map::new();
            for c in &unknown {
                reasons.insert(c.clone(), json!("unknownCapability"));
            }
            let (mut granted, mut denied): (Vec<String>, Vec<String>) =
                requested.into_iter().partition(|c| {
                    let why = missing_reason(sh, c).or((!allowed(c)).then_some("notGranted"));
                    if let Some(r) = why {
                        reasons.insert(c.clone(), json!(r));
                    }
                    why.is_none()
                });
            let raw_label = p.get("client").and_then(Value::as_str).unwrap_or("unknown");
            let client_label: String = raw_label
                .chars()
                .filter(|c| !c.is_control())
                .take(64)
                .collect();
            if let Some(pol) = sh.policy.as_ref().filter(|_| !granted.is_empty()) {
                // P2-1: check cooldown strictly BEFORE arming DialogGate so denied clients cannot
                // keep the host suspended or wipe other sessions' overlays without showing a dialog.
                let ok = if sh.limiter.is_session_cooling_down(peer_info, &client_label) {
                    vec![]
                } else {
                    match sh.dialog_gate.try_acquire_dialog() {
                        crate::approval::DialogAcquire::Acquired(_dialog) => {
                            let asked = granted.clone();
                            let allowed =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    pol(peer_info, &client_label, &asked)
                                }))
                                .unwrap_or_default();
                            if allowed.is_empty() {
                                sh.limiter.record_session_denial(peer_info, &client_label);
                            }
                            allowed
                        }
                        crate::approval::DialogAcquire::QueueFull
                        | crate::approval::DialogAcquire::DrainTimeout => {
                            // Never start denial cooldown on queue overflow or drain timeout (N6, P3-1).
                            vec![]
                        }
                    }
                };
                // The policy can only narrow, never widen.
                let (keep, drop): (Vec<String>, Vec<String>) =
                    granted.drain(..).partition(|c| ok.contains(c));
                granted = keep;
                for c in &drop {
                    reasons.insert(c.clone(), json!("policy"));
                }
                denied.extend(drop);
            }
            denied.extend(unknown);
            let s = Arc::new(Session {
                data_streams: Mutex::new(Vec::new()),
                // Host-scoped: a later host process recognises (and refuses) it as `hostRestarted`.
                id: format!("{}.{}", sh.hub.host_epoch, random_hex(8)),
                generation: AtomicU64::new(1),
                writable: AtomicBool::new(true),
                approved: Mutex::new(HashSet::new()),
                caps: granted.iter().cloned().collect(),
                released: std::sync::atomic::AtomicUsize::new(0),
                ops: Mutex::new(HashMap::new()),
                lease_until: Mutex::new(std::time::Instant::now() + sh.lease),
                hard_until: std::time::Instant::now() + sh.lease * 32,
                conn_key: conn_key.clone(),
                client_version: ver,
                client_label,
            });
            let out = json!({"session": s.id, "generation": 1, "granted": granted, "denied": denied,
                "deniedReasons": reasons, "hostId": sh.hub.host_epoch,
                "protocolVersion": version_string((PROTOCOL_MAJOR, ver.1.min(PROTOCOL_MINOR))),
                "hostProtocolVersion": version_string((PROTOCOL_MAJOR, PROTOCOL_MINOR)),
                "minClientVersion": version_string(MIN_CLIENT_VERSION)});
            sh.sessions.lock().unwrap().insert(s.id.clone(), s.clone());
            *session = Some(s);
            Ok(out)
        }
        "session.stop" => {
            let s = need_session(session)?;
            stop_now(sh, &s); // normally already done out of band by the reader thread
            let g = s.generation.fetch_add(1, Ordering::SeqCst) + 1;
            let released = s.released.swap(0, Ordering::SeqCst);
            Ok(json!({"stopped": true, "generation": g, "releasedSubscriptions": released}))
        }
        "session.close" => {
            let s = need_session(session)?;
            // Stop is terminal for the connection: a stopped session cannot be closed and
            // reopened to get a fresh write gate. The client must disconnect.
            if !s.writable.load(Ordering::SeqCst) {
                return Err(RpcError::new(
                    ErrorCode::Stopped,
                    "session.close",
                    "session was stopped; disconnect to start over",
                ));
            }
            stop_now(sh, &s);
            forget_session(sh, &s.id);
            *session = None;
            Ok(json!({"closed": true}))
        }
        "permissions.check" => {
            // G12: without `capability` the answer is the whole first-run report (every group, which OS permission,
            // which process holds it, how a person grants it). Read-only: the same probes as the per-capability form.
            if p.get("capability").is_none() {
                return Ok(serde_json::to_value(permissions_report(sh)).unwrap());
            }
            let cap = param(&p, "capability")?;
            let st = capability_permission(sh, cap);
            Ok(serde_json::to_value(st).unwrap())
        }
        "targets.list" => {
            let s = need_session(session)?;
            require(&s, "metadata.list", "targets.list")?;
            // Unapproved targets expose no title; app name only.
            let v: Vec<_> = sh
                .hub
                .list(&s.id)
                .into_iter()
                .map(|(r, d)| TargetInfo {
                    target: r,
                    kind: "window".into(),
                    app: d.app,
                    geometry_revision: d.geometry_revision,
                    title: None,
                    pid: d.pid,
                    proc_start_time: d.proc_start_time,
                })
                .collect();
            Ok(json!({"targets": v}))
        }
        "targets.pick" => {
            let s = need_session(session)?;
            require(&s, "target.select", "targets.pick")?;
            let r = TargetRef(param(&p, "target")?.into());
            let d = sh.hub.resolve(&s.id, &r)?;
            // P3-9: picking an already approved target (same session + incarnation) does not re-prompt.
            if s.approved.lock().unwrap().contains(&r) {
                return Ok(serde_json::to_value(sh.hub.info(&s.id, &r, true)?).unwrap());
            }
            let static_ok = match &sh.approve {
                Approve::All => Some(true),
                Approve::Apps(a) => Some(a.contains(&d.app)),
                Approve::None => None,
            };
            if static_ok == Some(false) {
                return Err(RpcError::new(
                    ErrorCode::ConsentNeeded,
                    "targets.pick",
                    "user has not approved this target",
                )
                .next("showHostConsent"));
            }
            if static_ok.is_none() {
                reserve_target_prompt(
                    sh,
                    "targets.pick",
                    "user has not approved this target",
                    peer_info,
                    &s.id,
                    &s.client_label,
                    in_batch,
                )?;
                let req = crate::approval::TargetApprovalRequest {
                    peer: peer_info,
                    session_id: &s.id,
                    client_label: &s.client_label,
                    subject: crate::approval::TargetApprovalSubject::Window {
                        target_ref: &r.0,
                        incarnation: d.incarnation,
                        app: &d.app,
                        title: Some(&d.title),
                    },
                };
                prompt_reserved_subject(
                    sh,
                    "targets.pick",
                    "user has not approved this target",
                    req,
                )?;
                // Post-Allow TOCTOU re-validation (F22): require writable + same incarnation AND app
                // (do NOT rely on geometry_revision).
                if !s.writable.load(Ordering::SeqCst) {
                    return Err(RpcError::new(
                        ErrorCode::Stopped,
                        "targets.pick",
                        "session stopped",
                    ));
                }
                let d2 = sh.hub.resolve(&s.id, &r)?;
                if d2.incarnation != d.incarnation || d2.app != d.app {
                    return Err(RpcError::new(
                        ErrorCode::StaleTarget,
                        "targets.pick",
                        "target changed while approval dialog was open",
                    )
                    .next("targets.list"));
                }
            }
            s.approved.lock().unwrap().insert(r.clone());
            Ok(serde_json::to_value(sh.hub.info(&s.id, &r, true)?).unwrap())
        }
        "capture.subscribe" => {
            let s = need_session(session)?;
            require(&s, "screen.read", "capture.subscribe")?;
            if !s.writable.load(Ordering::SeqCst) {
                return Err(RpcError::new(
                    ErrorCode::Stopped,
                    "capture.subscribe",
                    "session stopped",
                ));
            }
            let r = TargetRef(param(&p, "target")?.into());
            if !s.approved.lock().unwrap().contains(&r) {
                return Err(RpcError::new(
                    ErrorCode::NotAuthorized,
                    "capture.subscribe",
                    "target not approved for this session",
                )
                .next("targets.pick"));
            }
            let mine = sh.hub.session_subscription_count(&s.id);
            if mine >= MAX_SUBS {
                return Err(RpcError::new(
                    ErrorCode::ResourceLimit,
                    "capture.subscribe",
                    "too many subscriptions",
                ));
            }
            let fps = p.get("maxFps").and_then(Value::as_u64).unwrap_or(30) as u32;
            let sub = sh.hub.subscribe(&s.id, &r, fps)?;
            // A stop that raced this subscribe must not leave a capture behind for a stopped session.
            if !s.writable.load(Ordering::SeqCst) {
                sh.hub.unsubscribe(sub.id());
                return Err(RpcError::new(
                    ErrorCode::Stopped,
                    "capture.subscribe",
                    "session stopped",
                ));
            }
            Ok(
                json!({"subscription": sub.id(), "streamEpoch": sub.stream_epoch(), "queueLimit": 1, "delivery": "latest"}),
            )
        }
        "capture.latest" | "capture.next" => {
            let s = need_session(session)?;
            let sid = param(&p, "subscription")?;
            if sh.hub.session_of(sid).as_deref() != Some(&s.id) {
                return Err(RpcError::new(
                    ErrorCode::NotAuthorized,
                    "capture.read",
                    "unknown subscription",
                )); // never reveal other sessions'
            }
            let sub = sh.hub.subscription(sid).ok_or_else(|| {
                RpcError::new(ErrorCode::NotFound, "capture.read", "subscription gone")
            })?;
            let (meta, pl) = read_checked(
                sh,
                &s,
                &sub,
                method == "capture.latest",
                p.get("timeoutMs").and_then(Value::as_u64),
                p.get("maxAgeMs").and_then(Value::as_u64),
            )?;
            Ok(serde_json::to_value(FrameReply {
                meta,
                payload_b64: b64(&pl),
            })
            .unwrap())
        }
        "capture.dataChannel" => {
            let s = need_session(session)?;
            require(&s, "screen.read", "capture.dataChannel")?;
            require_data_channel_ready(&s, peer_info, "capture.dataChannel")?;
            let sid = param(&p, "subscription")?;
            if sh.hub.session_of(sid).as_deref() != Some(&s.id)
                || !s.writable.load(Ordering::SeqCst)
            {
                return Err(RpcError::new(
                    ErrorCode::NotAuthorized,
                    "capture.dataChannel",
                    "unknown subscription",
                ));
            }
            let mut t = sh.tickets.lock().unwrap();
            let now = std::time::Instant::now();
            check_ticket_quota(&mut t, &s.id, now, "capture.dataChannel")?;
            let ticket = format!("{}.{}", sh.hub.host_epoch, random_hex(24));
            t.insert(
                ticket.clone(),
                TicketEntry {
                    session_id: s.id.clone(),
                    owner_pid: peer_info.pid,
                    owner_pid_version: peer_info.pid_version,
                    kind: TicketKind::Capture {
                        subscription_id: sid.to_string(),
                    },
                    expires_at: now + Duration::from_secs(10),
                },
            );
            Ok(json!({"ticket": ticket, "maxFrameBytes": MAX_DATA_FRAME, "expiresInMs": 10_000}))
        }
        #[cfg(feature = "audio")]
        "audio.subscribe" => {
            let s = need_session(session)?;
            require(&s, "audio.system", "audio.subscribe")?;
            if !s.writable.load(Ordering::SeqCst) {
                return Err(RpcError::new(
                    ErrorCode::Stopped,
                    #[cfg(feature = "audio")]
                    "audio.subscribe",
                    "session stopped",
                ));
            }
            if sh.hub.audio.session_count(&s.id) >= MAX_SUBS {
                return Err(RpcError::new(
                    ErrorCode::ResourceLimit,
                    #[cfg(feature = "audio")]
                    "audio.subscribe",
                    "too many subscriptions",
                ));
            }
            let sub = sh.hub.audio_subscribe(&s.id)?;
            // A stop that raced this subscribe must not leave a capture behind for a stopped session.
            if !s.writable.load(Ordering::SeqCst) {
                sh.hub.audio.unsubscribe(sub.id());
                return Err(RpcError::new(
                    ErrorCode::Stopped,
                    #[cfg(feature = "audio")]
                    "audio.subscribe",
                    "session stopped",
                ));
            }
            Ok(
                json!({"subscription": sub.id(), "queueLimitMs": monio_native_core::audio::QUEUE_CAP_MS,
                "delivery": "fifo", "format": monio_native_core::audio::AUDIO_FORMAT}),
            )
        }
        #[cfg(feature = "audio")]
        "audio.dataChannel" => {
            let s = need_session(session)?;
            require(&s, "audio.system", "audio.dataChannel")?;
            require_data_channel_ready(&s, peer_info, "audio.dataChannel")?;
            let sid = param(&p, "subscription")?;
            if sh.hub.audio.session_of(sid).as_deref() != Some(&s.id)
                || !s.writable.load(Ordering::SeqCst)
            {
                return Err(RpcError::new(
                    ErrorCode::NotAuthorized,
                    #[cfg(feature = "audio")]
                    "audio.dataChannel",
                    "unknown subscription",
                ));
            }
            let mut t = sh.tickets.lock().unwrap();
            let now = std::time::Instant::now();
            check_ticket_quota(&mut t, &s.id, now, "audio.dataChannel")?;
            let ticket = format!("{}.{}", sh.hub.host_epoch, random_hex(24));
            t.insert(
                ticket.clone(),
                TicketEntry {
                    session_id: s.id.clone(),
                    owner_pid: peer_info.pid,
                    owner_pid_version: peer_info.pid_version,
                    kind: TicketKind::Audio {
                        subscription_id: sid.to_string(),
                    },
                    expires_at: now + Duration::from_secs(10),
                },
            );
            Ok(json!({"ticket": ticket, "maxFrameBytes": MAX_DATA_FRAME, "expiresInMs": 10_000}))
        }
        #[cfg(feature = "audio")]
        "audio.unsubscribe" => {
            let s = need_session(session)?;
            let sid = param(&p, "subscription")?;
            if sh.hub.audio.session_of(sid).as_deref() != Some(&s.id) {
                return Err(RpcError::new(
                    ErrorCode::NotFound,
                    #[cfg(feature = "audio")]
                    "audio.unsubscribe",
                    "unknown subscription",
                ));
            }
            Ok(json!({"released": sh.hub.audio.unsubscribe(sid)}))
        }
        "capture.unsubscribe" => {
            let s = need_session(session)?;
            let sid = param(&p, "subscription")?;
            if sh.hub.session_of(sid).as_deref() != Some(&s.id) {
                return Err(RpcError::new(
                    ErrorCode::NotFound,
                    "capture.unsubscribe",
                    "unknown subscription",
                ));
            }
            Ok(json!({"released": sh.hub.unsubscribe(sid)}))
        }
        "action.commit" => {
            // SIMULATED fixture action: "blue"/"green" counter +1 on a synthetic target.
            let s = need_session(session)?;
            require(&s, "ui.act", "action.commit")?;
            let op = param(&p, "opId")?.to_string();
            let fp = {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                p.to_string().hash(&mut h);
                h.finish()
            };
            if op.len() > MAX_ID_LEN {
                return Err(RpcError::new(
                    ErrorCode::BadRequest,
                    "action.commit",
                    "opId too long",
                ));
            }
            if let Some((f, res)) = s.ops.lock().unwrap().get(&op) {
                return if *f == fp {
                    Ok(res.clone())
                } else {
                    Err(RpcError::new(
                        ErrorCode::BadRequest,
                        "action.commit",
                        "opId reused with different parameters",
                    ))
                };
            }
            let gen_req = p.get("generation").and_then(Value::as_u64).unwrap_or(0);
            // Last check before dispatch: gate, generation, target, approval.
            if !s.writable.load(Ordering::SeqCst) {
                return Err(RpcError::new(
                    ErrorCode::Stopped,
                    "action.commit",
                    "session stopped; nothing dispatched",
                ));
            }
            if gen_req != s.generation.load(Ordering::SeqCst) {
                return Err(RpcError::new(
                    ErrorCode::NotAuthorized,
                    "action.commit",
                    "stale generation",
                ));
            }
            let r = TargetRef(param(&p, "target")?.into());
            if !s.approved.lock().unwrap().contains(&r) {
                return Err(RpcError::new(
                    ErrorCode::NotAuthorized,
                    "action.commit",
                    "target not approved",
                ));
            }
            let d = sh.hub.resolve(&s.id, &r)?;
            let color = param(&p, "color")?.to_string();
            if color != "blue" && color != "green" {
                return Err(RpcError::new(
                    ErrorCode::BadRequest,
                    "action.commit",
                    "color must be blue|green",
                ));
            }
            if s.ops.lock().unwrap().len() >= MAX_OPS {
                return Err(RpcError::new(
                    ErrorCode::ResourceLimit,
                    "action.commit",
                    "op cache full",
                ));
            }
            let n = {
                let mut m = sh.counters.lock().unwrap();
                let e = m.entry((d.id.clone(), color.clone())).or_insert(0);
                *e += 1;
                *e
            };
            let res = json!({"ack": "dispatched", "opId": op, "color": color, "counter": n, "simulated": true});
            s.ops.lock().unwrap().insert(op, (fp, res.clone()));
            Ok(res)
        }
        #[cfg(feature = "window")]
        "window.list" => {
            let s = need_session(session)?;
            require(&s, "window.list", "window.list")?;
            if !s.writable.load(Ordering::SeqCst) {
                return Err(RpcError::new(
                    ErrorCode::Stopped,
                    "window.list",
                    "session stopped",
                ));
            }
            let wp = sh.desktop.windows.as_ref().ok_or_else(|| {
                RpcError::new(
                    ErrorCode::Unsupported,
                    "window.list",
                    "no window provider in this host",
                )
                .reason("backendUnavailable")
            })?;
            let wins = wp.windows()?;
            // Capture targets of this session by native id: a window that is also a capture target gets its
            // session-bound target ref (approve it with targets.pick); only an approved one shows its title.
            let targets: HashMap<String, TargetRef> = sh
                .hub
                .list(&s.id)
                .into_iter()
                .map(|(r, d)| (d.id, r))
                .collect();
            let approved = s.approved.lock().unwrap().clone();
            let v: Vec<Value> = wins
                .into_iter()
                .map(|w| {
                    let t = targets.get(&w.id);
                    let ok = t.is_some_and(|t| approved.contains(t));
                    let mut o = json!({
                        "windowId": w.id, "pid": w.pid, "app": w.app, "onScreen": w.on_screen,
                        "frame": {"x": w.frame[0], "y": w.frame[1], "w": w.frame[2], "h": w.frame[3]},
                        "target": t.map(|t| t.0.clone()), "approved": ok,
                    });
                    if let Some(st) = w.proc_start_time {
                        o["procStartTime"] = json!(st);
                    }
                    if ok {
                        o["title"] = json!(w.title);
                    }
                    o
                })
                .collect();
            Ok(json!({"windows": v, "provider": wp.name(), "simulated": wp.is_simulated()}))
        }
        #[cfg(feature = "window")]
        "window.manage" => window_manage_call(sh, session, peer_info, &p, in_batch),
        #[cfg(feature = "display")]
        "display.list"
        | "display.pick"
        | "display.capture"
        | "display.snapshot"
        | "display.snapshotRelease" => display_call(sh, session, peer_info, method, &p, in_batch),
        #[cfg(feature = "ui-tree")]
        "ui.snapshot" => {
            use monio_native_core::uitree::{UiLimits, enforce, parents};
            let s = need_session(session)?;
            require(&s, "ui.read", "ui.snapshot")?;
            let stopped = || RpcError::new(ErrorCode::Stopped, "ui.snapshot", "session stopped");
            if !s.writable.load(Ordering::SeqCst) {
                return Err(stopped());
            }
            let r = TargetRef(param(&p, "target")?.into());
            // Same approval model as capture: the window must be approved for THIS session. Refuse, never prompt.
            if !s.approved.lock().unwrap().contains(&r) {
                return Err(RpcError::new(
                    ErrorCode::NotAuthorized,
                    "ui.snapshot",
                    "window not approved for this session",
                )
                .next("targets.pick"));
            }
            let d = sh.hub.resolve(&s.id, &r)?;
            let up = sh.desktop.ui.as_ref().ok_or_else(|| {
                RpcError::new(
                    ErrorCode::Unsupported,
                    "ui.snapshot",
                    "no accessibility provider in this host",
                )
                .reason("backendUnavailable")
            })?;
            let limits = UiLimits::clamp(
                p.get("maxDepth").and_then(Value::as_u64),
                p.get("maxElements").and_then(Value::as_u64),
            );
            let tree = enforce(up.snapshot(&d.id, limits)?, limits);
            // Stop wins; a window closed or replaced while we read it gives staleTarget, not its old tree.
            if !s.writable.load(Ordering::SeqCst) {
                return Err(stopped());
            }
            sh.hub.resolve(&s.id, &r)?;
            let par = parents(&tree.elements);
            let (sid, replaced) =
                sh.snapshots
                    .insert(&s.id, &r.0, limits.max_depth, tree.elements.clone());
            let els: Vec<Value> = tree
                .elements
                .iter()
                .enumerate()
                .map(|(i, e)| {
                    let mut o = serde_json::Map::new();
                    o.insert("elementToken".into(), json!(format!("{sid}:{i}")));
                    o.insert("index".into(), json!(i));
                    o.insert("parent".into(), json!(par[i]));
                    insert_ui_element_fields(&mut o, e);
                    Value::Object(o)
                })
                .collect();
            Ok(
                json!({"snapshot": sid, "target": r.0, "windowId": d.id, "app": d.app, "title": d.title,
                "elements": els, "truncated": tree.truncated, "replaced": replaced,
                "limits": {"maxDepth": limits.max_depth, "maxElements": limits.max_elements},
                "provider": up.name(), "simulated": up.is_simulated()}),
            )
        }
        #[cfg(feature = "ui-tree")]
        "ui.element" => {
            // Resolve one element token of this session (what `ui-act` will act on). Read-only.
            let s = need_session(session)?;
            require(&s, "ui.read", "ui.element")?;
            if !s.writable.load(Ordering::SeqCst) {
                return Err(RpcError::new(
                    ErrorCode::Stopped,
                    "ui.element",
                    "session stopped",
                ));
            }
            let tok = param(&p, "elementToken")?;
            let res = sh.snapshots.resolve(&s.id, tok)?;
            let (i, e) = (res.index, res.element);
            let r = TargetRef(res.target);
            if !s.approved.lock().unwrap().contains(&r) {
                return Err(RpcError::new(
                    ErrorCode::NotAuthorized,
                    "ui.element",
                    "window not approved for this session",
                )
                .next("targets.pick"));
            }
            sh.hub.resolve(&s.id, &r)?; // window gone or replaced: staleTarget
            let mut o = serde_json::Map::new();
            o.insert("elementToken".into(), json!(tok));
            o.insert("index".into(), json!(i));
            o.insert("target".into(), json!(r.0));
            insert_ui_element_fields(&mut o, &e);
            Ok(Value::Object(o))
        }
        #[cfg(feature = "input-control")]
        "input.act" => input_act(sh, session, &p),
        // The ONLY path that starts a recording (test record_one_call_site.rs).
        #[cfg(feature = "record")]
        "record.start" => {
            let s = need_session(session)?;
            let resolve = |t: &str| -> Result<(String, &'static str), RpcError> {
                if let Some(did) = t.strip_prefix("display:") {
                    #[cfg(feature = "display")]
                    {
                        if !s.caps.contains("screen.display.read") {
                            return Err(RpcError::new(
                                ErrorCode::NotAuthorized,
                                "record.start",
                                "capability screen.display.read was not granted to this session",
                            )
                            .reason("notGranted")
                            .next("session.open"));
                        }
                        if !sh.display.is_approved_display(&s.id, did) {
                            return Err(RpcError::new(
                                ErrorCode::NotAuthorized,
                                "record.start",
                                "display not approved for this session",
                            )
                            .reason("displayNotApproved")
                            .next("display.pick"));
                        }
                        return Ok((did.to_string(), "display"));
                    }
                    #[cfg(not(feature = "display"))]
                    {
                        let _ = did;
                        return Err(RpcError::new(
                            ErrorCode::Unsupported,
                            "record.start",
                            "display targets require display feature",
                        )
                        .reason("notCompiledIn"));
                    }
                }
                let r = TargetRef(t.into());
                if !s.approved.lock().unwrap().contains(&r) {
                    return Err(RpcError::new(
                        ErrorCode::NotAuthorized,
                        "record.start",
                        "target not approved for this session",
                    )
                    .reason("targetNotApproved")
                    .next("targets.pick"));
                }
                Ok((sh.hub.resolve(&s.id, &r)?.id, "window"))
            };
            let r = sh.record.start_recording(&record_caller(&s), &p, &resolve);
            if let Some(id) = r.as_ref().ok().and_then(|v| v["recordingId"].as_str()) {
                sh.minted_recordings.lock().unwrap().insert(id.to_string());
            }
            r
        }
        #[cfg(feature = "record")]
        "record.pause" | "record.resume" | "record.stop" | "record.state" | "record.list"
        | "record.release" | "record.discard" => {
            let s = need_session(session)?;
            let r = sh.record.call(method, &record_caller(&s), &p);
            match r {
                Err(e) if e.code == ErrorCode::NotFound && earlier_host_recording(sh, &p) => {
                    Err(host_restarted(method))
                }
                r => r,
            }
        }
        // The ONLY path that starts a trajectory (test trajectory_one_call_site.rs).
        #[cfg(feature = "trajectory")]
        "trajectory.start" => {
            let s = need_session(session)?;
            let simulated = sh.hub.provider_name().1;
            sh.traj
                .start_trajectory(&traj_caller(&s), &p, &sh.hub.host_epoch, simulated)
        }
        #[cfg(feature = "trajectory")]
        "trajectory.stop" | "trajectory.state" | "trajectory.export" | "trajectory.discard" => {
            let s = need_session(session)?;
            sh.traj.call(method, &traj_caller(&s), &p)
        }
        // The ONLY path that installs a global input hook (test inputhook_one_call_site.rs).
        #[cfg(feature = "input-hook")]
        "inputhook.start" => {
            let s = need_session(session)?;
            sh.hook.start_hook(&hook_caller(&s), &p)
        }
        #[cfg(feature = "input-hook")]
        "inputhook.stop" | "inputhook.state" | "inputhook.poll" => {
            let s = need_session(session)?;
            sh.hook.call(method, &hook_caller(&s), &p)
        }
        // The ONLY path that injects input (test inputhook_one_call_site.rs).
        #[cfg(feature = "input-inject")]
        "inputinject.send" => {
            let s = need_session(session)?;
            let _dialog_guard = sh.dialog_gate.enter_suspendable("inputinject.send")?;
            let resolve = |t: &str| inject_target(sh, &s, t);
            sh.hook.send_inject(&hook_caller(&s), &p, &resolve)
        }
        #[cfg(feature = "input-inject")]
        "inputinject.state" => {
            let s = need_session(session)?;
            sh.hook.inject_state(&hook_caller(&s))
        }
        #[cfg(feature = "menu")]
        "menu.list" | "menu.invoke" => menu_call(sh, session, method, &p),
        #[cfg(feature = "cursor")]
        "cursor.show" | "cursor.move" | "cursor.click" | "cursor.hide" | "cursor.state" => {
            let s = need_session(session)?;
            let _dialog_guard = sh.dialog_gate.enter_suspendable(method)?;
            require(&s, "cursor.control", method)?;
            if !s.writable.load(Ordering::SeqCst) {
                return Err(RpcError::new(ErrorCode::Stopped, method, "session stopped"));
            }
            let res = sh.cursor.dispatch(&s.id, method, &p)?;
            if !s.writable.load(Ordering::SeqCst) {
                sh.cursor.on_session_end(&s.id);
                return Err(RpcError::new(ErrorCode::Stopped, method, "session stopped"));
            }
            Ok(res)
        }
        #[cfg(feature = "annotation")]
        "annotation.draw" | "annotation.update" | "annotation.remove" | "annotation.clear"
        | "annotation.pointer" => {
            let s = need_session(session)?;
            let _dialog_guard = sh.dialog_gate.enter_suspendable(method)?;
            require(&s, "screen.annotate", method)?;
            if !s.writable.load(Ordering::SeqCst) {
                return Err(RpcError::new(ErrorCode::Stopped, method, "session stopped"));
            }
            let res = sh.annotation.dispatch(&s.id, method, &p)?;
            if !s.writable.load(Ordering::SeqCst) {
                sh.annotation.on_session_end(&s.id);
                return Err(RpcError::new(ErrorCode::Stopped, method, "session stopped"));
            }
            Ok(res)
        }
        #[cfg(feature = "encode")]
        "encode.capabilities"
        | "encode.start"
        | "encode.pull"
        | "encode.keyframe"
        | "encode.stop"
        | "encode.state" => encode_call(sh, session, method, &p),
        #[cfg(feature = "scroll-capture")]
        "scroll.capture" => scroll_capture_call(sh, session, &p),
        #[cfg(feature = "obs")]
        "obs.start" | "obs.publish" | "obs.unpublish" | "obs.stop" | "obs.status"
        | "obs.pushFrame" | "obs.pushAudio" => {
            let s = need_session(session)?;
            require(&s, "obs.publish", method)?;
            if !s.writable.load(Ordering::SeqCst) {
                return Err(RpcError::new(ErrorCode::Stopped, method, "session stopped"));
            }
            let res = sh.obs.dispatch(&s.id, method, &p)?;
            if !s.writable.load(Ordering::SeqCst) {
                sh.obs.on_session_end(&s.id);
                return Err(RpcError::new(ErrorCode::Stopped, method, "session stopped"));
            }
            Ok(res)
        }
        _ => Err(match monio_native_core::registry::group_of_method(method) {
            // A known method of a group this build lacks: say which kind of "missing" it is.
            Some(g) => RpcError::new(
                ErrorCode::Unsupported,
                "rpc",
                format!(
                    "method belongs to group {} which this host does not serve",
                    g.id
                ),
            )
            .reason(match group_state(sh, g.id) {
                "available" => "backendUnavailable",
                r => r,
            }),
            None => RpcError::new(ErrorCode::Unsupported, "rpc", "unknown method"),
        }),
    }
}

/// `stopped` + reason `hostRestarted`: the id or session belongs to an earlier host process. Not retryable; the
/// client reconnects and opens a NEW session (with a fresh approval), nothing is re-bound.
fn host_restarted(stage: &str) -> RpcError {
    RpcError::new(
        ErrorCode::Stopped,
        stage,
        "the host restarted; ids from the earlier host process are void",
    )
    .reason("hostRestarted")
    .next("session.open")
}

/// Request params naming a host-scoped id (`<hostId>.<rest>`), plus an explicit `hostId` pin.
const HOST_SCOPED_KEYS: &[&str] = &[
    "session",
    "sessionId",
    "target",
    "subscription",
    "ticket",
    "elementToken",
    "encoderId",
];

/// Refusal for a request that pins another `hostId` or carries a host-scoped id minted by another host process.
/// Ids of THIS host, ids of no host-scoped form and absent fields pass (their own checks apply).
fn stale_host_ref(sh: &Shared, method: &str, p: &Value) -> Option<RpcError> {
    let me = sh.hub.host_epoch.as_str();
    if let Some(pin) = p.get("hostId")
        && pin.as_str() != Some(me)
    {
        return Some(host_restarted(method));
    }
    HOST_SCOPED_KEYS
        .iter()
        .filter_map(|k| p.get(*k).and_then(Value::as_str))
        .any(|id| host_scope(id).is_some_and(|h| h != me))
        .then(|| host_restarted(method))
}

/// A `recordingId` this host process never returned that names a recording in the recordings directory: it was
/// minted by an earlier host process on the same directory.
#[cfg(feature = "record")]
fn earlier_host_recording(sh: &Shared, p: &Value) -> bool {
    let Some(id) = p.get("recordingId").and_then(Value::as_str) else {
        return false;
    };
    let safe = !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !safe || sh.minted_recordings.lock().unwrap().contains(id) {
        return false;
    }
    let Some(dir) = sh.desktop.record.as_ref().and_then(|c| c.dir.as_ref()) else {
        return false;
    };
    ["partial", "rec"]
        .iter()
        .any(|ext| dir.join(format!("{id}.{ext}")).exists())
}

/// Client protocol version at `session.open`: `protocolVersion` if given (it must be well formed and agree with
/// the hello major), else the version the client declared at hello. Major mismatch or older than
/// `MIN_CLIENT_VERSION` is `unsupported` + `versionMismatch`. A newer minor is accepted (features it alone knows
/// are ignored).
fn negotiate_version(p: &Value, hello: Option<(u32, u32)>) -> Result<(u32, u32), RpcError> {
    let mismatch = |why: String| {
        RpcError::new(ErrorCode::Unsupported, "session.open", why)
            .reason("versionMismatch")
            .next("upgrade")
    };
    let declared = match p.get("protocolVersion") {
        None => hello,
        Some(v) => Some(v.as_str().and_then(parse_version).ok_or_else(|| {
            RpcError::new(
                ErrorCode::BadRequest,
                "session.open",
                "protocolVersion must be \"major.minor\"",
            )
            .reason("badParams")
        })?),
    };
    // Fail closed: no version at all (no hello) is never served.
    let v = declared.ok_or_else(|| mismatch("client protocol version unknown".into()))?;
    if hello.is_some_and(|h| h.0 != v.0) || v.0 != PROTOCOL_MAJOR {
        return Err(mismatch(format!(
            "host speaks protocol {}",
            version_string((PROTOCOL_MAJOR, PROTOCOL_MINOR))
        )));
    }
    if v < MIN_CLIENT_VERSION {
        return Err(mismatch(format!(
            "host needs client protocol {} or newer",
            version_string(MIN_CLIENT_VERSION)
        )));
    }
    Ok(v)
}

/// Group `display` (G7): capability, write gate, then the group's own refusals (see `crate::display`).
#[cfg(feature = "window")]
fn resolve_launch_path(
    bundle_id: Option<&str>,
    app_path: Option<&str>,
    simulated: bool,
    stage: &'static str,
) -> Result<String, RpcError> {
    if let Some(ap) = app_path {
        let canon = std::fs::canonicalize(ap).map_err(|e| {
            RpcError::new(
                ErrorCode::NotFound,
                stage,
                format!("cannot resolve appPath `{ap}`: {e}"),
            )
            .reason("targetNotFound")
        })?;
        let s = canon.to_string_lossy().into_owned();
        if s.len() > crate::approval::MAX_PATH_BYTES {
            return Err(RpcError::new(
                ErrorCode::BadRequest,
                stage,
                "resolved appPath exceeds maximum length",
            )
            .reason("badParams"));
        }
        return Ok(s);
    }
    if let Some(bid) = bundle_id {
        #[cfg(target_os = "macos")]
        if let Some(path) = resolve_bundle_path_macos(bid) {
            if path.len() > crate::approval::MAX_PATH_BYTES {
                return Err(RpcError::new(
                    ErrorCode::BadRequest,
                    stage,
                    "resolved app path exceeds maximum length",
                )
                .reason("badParams"));
            }
            return Ok(path);
        }
        if simulated {
            return Ok(format!("bundle://{bid}"));
        }
        return Err(RpcError::new(
            ErrorCode::NotFound,
            stage,
            format!("cannot resolve bundleId `{bid}` to an app path"),
        )
        .reason("targetNotFound"));
    }
    Err(RpcError::new(
        ErrorCode::BadRequest,
        stage,
        "launchApp requires bundleId or appPath",
    )
    .reason("badParams"))
}

/// Read the real `CFBundleIdentifier` from an app bundle path on macOS (P2-2).
#[cfg(all(feature = "window", target_os = "macos"))]
fn read_bundle_identifier_macos(app_path: &str) -> Option<String> {
    use std::ffi::c_void;
    type CFTypeRef = *const c_void;
    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: CFTypeRef);
        fn CFURLCreateFromFileSystemRepresentation(
            alloc: CFTypeRef,
            buffer: *const u8,
            buf_len: isize,
            is_directory: u8,
        ) -> CFTypeRef;
        fn CFBundleCreate(alloc: CFTypeRef, bundle_url: CFTypeRef) -> CFTypeRef;
        fn CFBundleGetIdentifier(bundle: CFTypeRef) -> CFTypeRef;
        fn CFStringGetCString(
            s: CFTypeRef,
            buf: *mut libc::c_char,
            buf_size: isize,
            encoding: u32,
        ) -> u8;
    }
    let bytes = app_path.as_bytes();
    unsafe {
        let url = CFURLCreateFromFileSystemRepresentation(
            std::ptr::null(),
            bytes.as_ptr(),
            bytes.len() as isize,
            1,
        );
        if url.is_null() {
            return None;
        }
        let bundle = CFBundleCreate(std::ptr::null(), url);
        CFRelease(url);
        if bundle.is_null() {
            return None;
        }
        let id = CFBundleGetIdentifier(bundle);
        let out = if !id.is_null() {
            let mut buf = vec![0u8; 512];
            if CFStringGetCString(
                id,
                buf.as_mut_ptr().cast(),
                buf.len() as isize,
                K_CF_STRING_ENCODING_UTF8,
            ) != 0
            {
                buf.iter()
                    .position(|b| *b == 0)
                    .map(|n| String::from_utf8_lossy(&buf[..n]).into_owned())
            } else {
                None
            }
        } else {
            None
        };
        CFRelease(bundle);
        out
    }
}

/// Resolve running processes whose enclosing `.app` bundle has `bundle_id` (P3-7).
#[cfg(all(feature = "window", target_os = "macos"))]
fn resolve_bundle_processes_macos(bundle_id: &str) -> Vec<(i32, String, String)> {
    unsafe extern "C" {
        fn proc_listallpids(buffer: *mut std::ffi::c_void, buffersize: libc::c_int) -> libc::c_int;
    }
    let count = unsafe { proc_listallpids(std::ptr::null_mut(), 0) };
    if count <= 0 {
        return vec![];
    }
    let cap = (count as usize).saturating_add(64);
    let mut pids = vec![0i32; cap];
    let bytes = (pids.len() * std::mem::size_of::<i32>()) as libc::c_int;
    let n = unsafe { proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    if n <= 0 {
        return vec![];
    }
    let self_pid = std::process::id() as i32;
    let mut matches = Vec::new();
    for pid in pids.into_iter().take(n as usize) {
        if pid <= 0 || pid == self_pid {
            continue;
        }
        let Some(info) = crate::peer::inspect_process(pid) else {
            continue;
        };
        let Some(exe) = info.exe_path else {
            continue;
        };
        let Some(idx) = exe.find(".app/") else {
            continue;
        };
        let bundle_root = &exe[..idx + 4];
        if read_bundle_identifier_macos(bundle_root).as_deref() == Some(bundle_id) {
            matches.push((pid, exe, info.identity_token));
        }
    }
    matches.sort_by_key(|(pid, _, _)| *pid);
    matches
}

#[cfg(all(feature = "window", target_os = "macos"))]
fn resolve_bundle_path_macos(bundle_id: &str) -> Option<String> {
    use std::ffi::{CString, c_void};
    type CFTypeRef = *const c_void;
    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: CFTypeRef);
        fn CFStringCreateWithCString(
            alloc: CFTypeRef,
            s: *const libc::c_char,
            enc: u32,
        ) -> CFTypeRef;
        fn CFArrayGetCount(arr: CFTypeRef) -> isize;
        fn CFArrayGetValueAtIndex(arr: CFTypeRef, idx: isize) -> CFTypeRef;
        fn CFURLGetFileSystemRepresentation(
            url: CFTypeRef,
            resolve: u8,
            buf: *mut u8,
            max: isize,
        ) -> u8;
    }
    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        fn LSCopyApplicationURLsForBundleIdentifier(
            in_bundle_id: CFTypeRef,
            out_error: *mut CFTypeRef,
        ) -> CFTypeRef;
    }
    let cstr = CString::new(bundle_id).ok()?;
    unsafe {
        let cf_bid =
            CFStringCreateWithCString(std::ptr::null(), cstr.as_ptr(), K_CF_STRING_ENCODING_UTF8);
        if cf_bid.is_null() {
            return None;
        }
        let mut err: CFTypeRef = std::ptr::null();
        let urls = LSCopyApplicationURLsForBundleIdentifier(cf_bid, &mut err);
        CFRelease(cf_bid);
        if !err.is_null() {
            CFRelease(err);
        }
        if urls.is_null() {
            return None;
        }
        let out = if CFArrayGetCount(urls) > 0 {
            let url = CFArrayGetValueAtIndex(urls, 0);
            if !url.is_null() {
                let mut buf = vec![0u8; 4096];
                if CFURLGetFileSystemRepresentation(url, 1, buf.as_mut_ptr(), buf.len() as isize)
                    != 0
                {
                    buf.iter()
                        .position(|b| *b == 0)
                        .map(|n| String::from_utf8_lossy(&buf[..n]).into_owned())
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        CFRelease(urls);
        out
    }
}

#[cfg(feature = "window")]
fn resolve_target_process(
    sh: &Shared,
    pid: i32,
    simulated: bool,
    stage: &'static str,
) -> Result<(String, String, String), RpcError> {
    if let Some(info) = crate::peer::inspect_process(pid) {
        let exe_path = info.exe_path.ok_or_else(|| {
            RpcError::new(
                ErrorCode::ConsentNeeded,
                stage,
                "cannot resolve process executable path",
            )
            .next("showHostConsent")
        })?;
        let app_name = std::path::Path::new(&exe_path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_string();
        return Ok((exe_path, app_name, info.identity_token));
    }
    if simulated
        && let Some(wp) = &sh.desktop.windows
        && let Ok(ws) = wp.windows()
        && let Some(w) = ws.into_iter().find(|w| w.pid == pid)
    {
        return Ok((
            format!("synthetic://{}", w.app),
            w.app.clone(),
            format!("synthetic:pid:{pid}:{}", w.app),
        ));
    }
    Err(RpcError::new(
        ErrorCode::NotFound,
        stage,
        format!("cannot resolve process pid {pid}"),
    )
    .reason("targetNotFound"))
}

#[cfg(feature = "window")]
fn window_manage_call(
    sh: &Arc<Shared>,
    session: &Option<Arc<Session>>,
    peer_info: &crate::peer::PeerInfo,
    p: &Value,
    in_batch: bool,
) -> Result<Value, RpcError> {
    use monio_native_core::window::{WindowFrame, WindowManageOp};
    const M: &str = "window.manage";
    let s = need_session(session)?;
    let mut dialog_guard = Some(sh.dialog_gate.enter_suspendable(M)?);
    require(&s, "window.manage", M)?;
    let stopped = || RpcError::new(ErrorCode::Stopped, M, "session stopped");
    if !s.writable.load(Ordering::SeqCst) {
        return Err(stopped());
    }
    let wmp = sh.desktop.window_manage.as_ref().ok_or_else(|| {
        RpcError::new(
            ErrorCode::Unsupported,
            M,
            "no window manage provider in this host",
        )
        .reason("backendUnavailable")
    })?;
    let bad = |msg: &str| RpcError::new(ErrorCode::BadRequest, M, msg).reason("badParams");
    let op = p
        .get("op")
        .and_then(Value::as_str)
        .ok_or_else(|| bad("missing string `op`"))?;

    let opt_non_empty_str = |key: &str| -> Result<Option<String>, RpcError> {
        match p.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .ok_or_else(|| bad(&format!("`{key}` must be a non-empty string")))
                .map(Some),
        }
    };
    let opt_pid = || -> Result<Option<i32>, RpcError> {
        match p.get("pid") {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v
                .as_i64()
                .filter(|&n| (1..=i32::MAX as i64).contains(&n))
                .map(|n| Some(n as i32))
                .ok_or_else(|| bad("`pid` must be a positive integer")),
        }
    };

    let target_arg = opt_non_empty_str("target")?;
    let window_id_arg = opt_non_empty_str("windowId")?;
    let pid_arg = opt_pid()?;

    let resolve_approved_window =
        |target: Option<&str>, window_id: Option<&str>| -> Result<String, RpcError> {
            let not_approved = || {
                RpcError::new(
                    ErrorCode::NotAuthorized,
                    M,
                    "window not approved for this session",
                )
                .reason("targetNotApproved")
                .next("targets.pick")
            };
            if let Some(t_str) = target {
                let r = TargetRef(t_str.into());
                if !s.approved.lock().unwrap().contains(&r) {
                    return Err(not_approved());
                }
                let d = sh.hub.resolve(&s.id, &r)?;
                if let Some(wid) = window_id
                    && wid != d.id
                {
                    return Err(bad("target and windowId refer to different windows"));
                }
                return Ok(d.id);
            }
            let wid = window_id.ok_or_else(|| bad("target or windowId is required"))?;
            let approved = s.approved.lock().unwrap().clone();
            if let Some((r, _)) = sh.hub.list(&s.id).into_iter().find(|(_, d)| d.id == wid) {
                if approved.contains(&r) {
                    return Ok(wid.to_string());
                }
                return Err(not_approved());
            }
            if let Some(wp) = &sh.desktop.windows {
                if wp.windows()?.into_iter().any(|w| w.id == wid) {
                    return Err(not_approved());
                }
                return Err(RpcError::new(ErrorCode::NotFound, M, "window not found")
                    .reason("targetNotFound")
                    .next("window.list"));
            }
            Err(not_approved())
        };

    let resolve_pid_for_window = |wid: &str| -> Option<i32> {
        sh.desktop
            .windows
            .as_ref()
            .and_then(|wp| wp.windows().ok())
            .and_then(|ws| ws.into_iter().find(|w| w.id == wid))
            .map(|w| w.pid)
    };

    let is_pid_permitted = |pid: i32| -> bool {
        let approved = s.approved.lock().unwrap().clone();
        let approved_native_ids: HashSet<String> = sh
            .hub
            .list(&s.id)
            .into_iter()
            .filter(|(r, _)| approved.contains(r))
            .map(|(_, d)| d.id)
            .collect();
        if let Some(wp) = &sh.desktop.windows
            && let Ok(ws) = wp.windows()
        {
            if ws
                .iter()
                .any(|w| w.pid == pid && approved_native_ids.contains(&w.id))
            {
                return true;
            }
            if let Approve::Apps(apps) = &sh.approve {
                return ws.iter().any(|w| w.pid == pid && apps.contains(&w.app));
            }
        }
        matches!(sh.approve, Approve::All)
    };

    let wm_op = match op {
        "focus" => {
            if target_arg.is_some() || window_id_arg.is_some() {
                let wid = resolve_approved_window(target_arg.as_deref(), window_id_arg.as_deref())?;
                let pid = pid_arg.or_else(|| resolve_pid_for_window(&wid));
                WindowManageOp::Focus {
                    window_id: Some(wid),
                    pid,
                }
            } else if let Some(pid) = pid_arg {
                if !is_pid_permitted(pid) {
                    if !matches!(sh.approve, Approve::None) {
                        return Err(RpcError::new(
                            ErrorCode::ConsentNeeded,
                            M,
                            "process not approved by host policy",
                        )
                        .next("showHostConsent"));
                    }
                    // P2-1, P3-8: check eligibility/rate-limit BEFORE probing PID or arming DialogGate.
                    reserve_target_prompt(
                        sh,
                        M,
                        "process not approved by host policy",
                        peer_info,
                        &s.id,
                        &s.client_label,
                        in_batch,
                    )?;
                    let (exe_path, app_name, identity_token) =
                        resolve_target_process(sh, pid, wmp.is_simulated(), M)?;
                    // Release our in-flight suspendable guard so DialogGate can drain cleanly.
                    dialog_guard.take();
                    let req = crate::approval::TargetApprovalRequest {
                        peer: peer_info,
                        session_id: &s.id,
                        client_label: &s.client_label,
                        subject: crate::approval::TargetApprovalSubject::ProcessFocus {
                            pid,
                            exe_path: &exe_path,
                            app_name: &app_name,
                            identity_token: &identity_token,
                        },
                    };
                    prompt_reserved_subject(sh, M, "process not approved by host policy", req)?;
                    if !s.writable.load(Ordering::SeqCst) {
                        return Err(stopped());
                    }
                    // Post-Allow TOCTOU re-validation (F8): require same exe_path AND identity_token.
                    let (exe2, _, id2) = resolve_target_process(sh, pid, wmp.is_simulated(), M)?;
                    if exe2 != exe_path || id2 != identity_token {
                        return Err(RpcError::new(
                            ErrorCode::StaleTarget,
                            M,
                            "process changed while approval dialog was open",
                        ));
                    }
                }
                WindowManageOp::Focus {
                    window_id: None,
                    pid: Some(pid),
                }
            } else {
                return Err(bad("focus requires target, windowId, or pid"));
            }
        }
        "setFrame" => {
            let wid = resolve_approved_window(target_arg.as_deref(), window_id_arg.as_deref())?;
            let f_obj = p
                .get("frame")
                .and_then(Value::as_object)
                .ok_or_else(|| bad("setFrame requires `frame: {x, y, w, h}`"))?;
            let f_num = |k: &str| -> Result<f64, RpcError> {
                f_obj
                    .get(k)
                    .and_then(Value::as_f64)
                    .ok_or_else(|| bad(&format!("frame.{k} must be a number")))
            };
            let frame = WindowFrame {
                x: f_num("x")?,
                y: f_num("y")?,
                w: f_num("w")?,
                h: f_num("h")?,
            };
            frame.validate()?;
            let pid = pid_arg.or_else(|| resolve_pid_for_window(&wid));
            WindowManageOp::SetFrame {
                window_id: wid,
                pid,
                frame,
            }
        }
        "launchApp" => {
            let bundle_id = opt_non_empty_str("bundleId")?;
            let app_path = opt_non_empty_str("appPath")?;
            if bundle_id.is_none() && app_path.is_none() {
                return Err(bad("launchApp requires bundleId or appPath"));
            }
            let static_ok = match &sh.approve {
                Approve::All => Some(true),
                Approve::None => None,
                Approve::Apps(apps) => {
                    let b_ok = bundle_id.as_ref().is_some_and(|b| apps.contains(b));
                    let p_ok = app_path.as_ref().is_some_and(|ap| {
                        apps.contains(ap)
                            || std::path::Path::new(ap)
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .is_some_and(|stem| apps.iter().any(|a| a == stem))
                    });
                    Some(b_ok || p_ok)
                }
            };
            if static_ok == Some(false) {
                return Err(RpcError::new(
                    ErrorCode::ConsentNeeded,
                    M,
                    "host policy does not approve launching this app",
                )
                .next("showHostConsent"));
            }
            if static_ok.is_none() {
                // P2-1, P3-8: check eligibility/rate-limit BEFORE probing paths or arming DialogGate.
                reserve_target_prompt(
                    sh,
                    M,
                    "host policy does not approve launching this app",
                    peer_info,
                    &s.id,
                    &s.client_label,
                    in_batch,
                )?;
                let resolved_path = resolve_launch_path(
                    bundle_id.as_deref(),
                    app_path.as_deref(),
                    wmp.is_simulated(),
                    M,
                )?;
                let app_name = std::path::Path::new(&resolved_path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&resolved_path)
                    .to_string();
                // P2-2: never show an unverified caller bundleId as a host-resolved detail.
                // When appPath is given, read the real identifier from the bundle; refuse mismatch,
                // and omit caller bundleId if the host cannot read one from disk.
                let host_bundle_id: Option<String> = if app_path.is_some() {
                    #[cfg(target_os = "macos")]
                    let read_bid = read_bundle_identifier_macos(&resolved_path);
                    #[cfg(not(target_os = "macos"))]
                    let read_bid: Option<String> = None;
                    if let (Some(caller), Some(actual)) = (&bundle_id, &read_bid)
                        && caller != actual
                    {
                        return Err(RpcError::new(
                            ErrorCode::BadRequest,
                            M,
                            "bundleId does not match the resolved appPath bundle",
                        )
                        .reason("badParams"));
                    }
                    read_bid
                } else {
                    bundle_id.clone()
                };
                dialog_guard.take();
                let req = crate::approval::TargetApprovalRequest {
                    peer: peer_info,
                    session_id: &s.id,
                    client_label: &s.client_label,
                    subject: crate::approval::TargetApprovalSubject::AppLaunch {
                        app_name: &app_name,
                        bundle_id: host_bundle_id.as_deref(),
                        resolved_app_path: &resolved_path,
                    },
                };
                prompt_reserved_subject(
                    sh,
                    M,
                    "host policy does not approve launching this app",
                    req,
                )?;
                if !s.writable.load(Ordering::SeqCst) {
                    return Err(stopped());
                }
                // Post-Allow TOCTOU re-validation (F8): exact canonical path match.
                let resolved_after = resolve_launch_path(
                    bundle_id.as_deref(),
                    app_path.as_deref(),
                    wmp.is_simulated(),
                    M,
                )?;
                if resolved_after != resolved_path {
                    return Err(RpcError::new(
                        ErrorCode::StaleTarget,
                        M,
                        "app path changed while approval dialog was open",
                    ));
                }
                WindowManageOp::LaunchApp {
                    bundle_id: host_bundle_id,
                    app_path: Some(resolved_after),
                }
            } else {
                WindowManageOp::LaunchApp {
                    bundle_id,
                    app_path,
                }
            }
        }
        "killApp" => {
            let bundle_id = opt_non_empty_str("bundleId")?;
            let force = match p.get("force") {
                None | Some(Value::Null) => false,
                Some(v) => v
                    .as_bool()
                    .ok_or_else(|| bad("`force` must be a boolean"))?,
            };
            if pid_arg.is_none() && bundle_id.is_none() {
                return Err(bad("killApp requires pid or bundleId"));
            }
            if pid_arg == Some(std::process::id() as i32) {
                return Err(bad("cannot kill host process"));
            }
            let static_ok = match &sh.approve {
                Approve::All => Some(true),
                Approve::None => None,
                Approve::Apps(apps) => {
                    let p_ok = pid_arg.is_some_and(is_pid_permitted);
                    let b_ok = bundle_id.as_ref().is_some_and(|b| apps.contains(b));
                    Some(p_ok || b_ok)
                }
            };
            if static_ok == Some(false) {
                return Err(RpcError::new(
                    ErrorCode::ConsentNeeded,
                    M,
                    "host policy does not approve terminating this app",
                )
                .next("showHostConsent"));
            }
            if static_ok.is_none() {
                // P2-1, P3-8: check eligibility/rate-limit BEFORE probing PIDs/bundles or arming DialogGate.
                reserve_target_prompt(
                    sh,
                    M,
                    "host policy does not approve terminating this app",
                    peer_info,
                    &s.id,
                    &s.client_label,
                    in_batch,
                )?;
                let resolved = if let Some(pid) = pid_arg {
                    Some(resolve_target_process(sh, pid, wmp.is_simulated(), M)?)
                } else {
                    None
                };
                // P3-7: when killing by bundleId without a PID, resolve matching running processes
                // on the host so the prompt displays exactly which PIDs/paths will be terminated.
                let resolved_bundle: Vec<(i32, String, String)> = if pid_arg.is_none()
                    && let Some(ref bid) = bundle_id
                {
                    #[cfg(target_os = "macos")]
                    {
                        let found = resolve_bundle_processes_macos(bid);
                        if found.is_empty() && !wmp.is_simulated() {
                            return Err(RpcError::new(
                                ErrorCode::NotFound,
                                M,
                                format!("no running process found for bundleId `{bid}`"),
                            )
                            .reason("targetNotFound"));
                        }
                        found
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        let _ = bid;
                        if !wmp.is_simulated() {
                            return Err(RpcError::new(
                                ErrorCode::ConsentNeeded,
                                M,
                                "cannot resolve processes for bundleId on this platform",
                            )
                            .next("showHostConsent"));
                        }
                        vec![]
                    }
                } else {
                    vec![]
                };
                let target_labels: Vec<String> = resolved_bundle
                    .iter()
                    .map(|(pid, exe, _)| format!("pid {pid}: {exe}"))
                    .collect();
                dialog_guard.take();
                let req = crate::approval::TargetApprovalRequest {
                    peer: peer_info,
                    session_id: &s.id,
                    client_label: &s.client_label,
                    subject: crate::approval::TargetApprovalSubject::AppKill {
                        pid: pid_arg,
                        bundle_id: bundle_id.as_deref(),
                        exe_path: resolved.as_ref().map(|(e, _, _)| e.as_str()),
                        resolved_targets: &target_labels,
                        force,
                    },
                };
                prompt_reserved_subject(
                    sh,
                    M,
                    "host policy does not approve terminating this app",
                    req,
                )?;
                if !s.writable.load(Ordering::SeqCst) {
                    return Err(stopped());
                }
                // Post-Allow TOCTOU re-validation (F8): for kill by pid, require same exe_path AND identity_token.
                if let (Some(pid), Some((exe_path, _, identity_token))) = (pid_arg, &resolved) {
                    let (exe2, _, id2) = resolve_target_process(sh, pid, wmp.is_simulated(), M)?;
                    if &exe2 != exe_path || &id2 != identity_token {
                        return Err(RpcError::new(
                            ErrorCode::StaleTarget,
                            M,
                            "process changed while approval dialog was open",
                        ));
                    }
                }
                // Post-Allow TOCTOU re-validation (P3-7): for kill by bundleId, require same target set.
                #[cfg(target_os = "macos")]
                if pid_arg.is_none()
                    && let Some(ref bid) = bundle_id
                {
                    let after = resolve_bundle_processes_macos(bid);
                    if after != resolved_bundle {
                        return Err(RpcError::new(
                            ErrorCode::StaleTarget,
                            M,
                            "running processes for bundleId changed while approval dialog was open",
                        ));
                    }
                }
            }
            WindowManageOp::KillApp {
                pid: pid_arg,
                bundle_id,
                force,
            }
        }
        _ => return Err(bad("op must be focus|setFrame|launchApp|killApp")),
    };

    let res = wmp.manage(&wm_op)?;
    drop(dialog_guard);
    if !s.writable.load(Ordering::SeqCst) {
        return Err(stopped());
    }
    let mut out = serde_json::to_value(&res)
        .map_err(|e| RpcError::new(ErrorCode::Internal, M, format!("serialize result: {e}")))?;
    out["provider"] = json!(wmp.name());
    out["simulated"] = json!(wmp.is_simulated());
    Ok(out)
}

#[cfg(feature = "display")]
fn display_call(
    sh: &Arc<Shared>,
    session: &Option<Arc<Session>>,
    peer_info: &crate::peer::PeerInfo,
    method: &str,
    p: &Value,
    in_batch: bool,
) -> Result<Value, RpcError> {
    let s = need_session(session)?;
    require(&s, crate::display::NEEDS, method)?;
    let stopped = || RpcError::new(ErrorCode::Stopped, method, "session stopped");
    if !s.writable.load(Ordering::SeqCst) {
        return Err(stopped());
    }
    if method == "display.pick" {
        let id = p
            .get("displayId")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                RpcError::new(ErrorCode::BadRequest, method, "missing string `displayId`")
                    .reason("badParams")
            })?;
        let (d, layout_gen) = sh.display.find_with_gen(method, id)?;
        // A whole display shows everything on it: Approve::Apps stays strictly denied;
        // Approve::None consults target_policy when configured.
        let static_ok = match &sh.approve {
            Approve::All => Some(true),
            Approve::Apps(_) => Some(false),
            Approve::None => None,
        };
        if static_ok == Some(false) {
            return Err(RpcError::new(
                ErrorCode::ConsentNeeded,
                method,
                "user has not approved this display",
            )
            .next("showHostConsent"));
        }
        if static_ok.is_none() {
            reserve_target_prompt(
                sh,
                "display.pick",
                "user has not approved this display",
                peer_info,
                &s.id,
                &s.client_label,
                in_batch,
            )?;
            let req = crate::approval::TargetApprovalRequest {
                peer: peer_info,
                session_id: &s.id,
                client_label: &s.client_label,
                subject: crate::approval::TargetApprovalSubject::Display {
                    display_id: &d.id,
                    primary: d.primary,
                    pixel_size: d.pixel_size,
                    layout_generation: layout_gen,
                },
            };
            prompt_reserved_subject(
                sh,
                "display.pick",
                "user has not approved this display",
                req,
            )?;
            if !s.writable.load(Ordering::SeqCst) {
                return Err(stopped());
            }
            // Post-Allow TOCTOU re-validation (F22, P3-2): require same layout_generation,
            // pixel_size, frame, scale, AND primary flag.
            let (d2, layout_gen2) = sh.display.find_with_gen(method, id)?;
            if layout_gen2 != layout_gen
                || d2.pixel_size != d.pixel_size
                || d2.frame != d.frame
                || d2.scale != d.scale
                || d2.primary != d.primary
            {
                return Err(RpcError::new(
                    ErrorCode::StaleTarget,
                    method,
                    "display layout changed while approval dialog was open",
                )
                .next("display.list"));
            }
        }
        return sh.display.record_approved(&s.id, method, &d.id);
    }
    if method == "display.snapshot" {
        require_data_channel_ready(&s, peer_info, method)?;
        let meta = sh.display.stage_snapshot(&sh.hub.host_epoch, &s.id, p)?;
        if !s.writable.load(Ordering::SeqCst) {
            sh.display.release_snapshot(&s.id, &meta.snapshot_id);
            return Err(stopped());
        }
        let ticket = format!("{}.{}", sh.hub.host_epoch, random_hex(24));
        {
            let mut t = sh.tickets.lock().unwrap();
            let now = std::time::Instant::now();
            if let Err(e) = check_ticket_quota(&mut t, &s.id, now, method) {
                drop(t);
                sh.display.release_snapshot(&s.id, &meta.snapshot_id);
                return Err(e);
            }
            t.insert(
                ticket.clone(),
                TicketEntry {
                    session_id: s.id.clone(),
                    owner_pid: peer_info.pid,
                    owner_pid_version: peer_info.pid_version,
                    kind: TicketKind::Snapshot {
                        snapshot_id: meta.snapshot_id.clone(),
                    },
                    expires_at: now + Duration::from_millis(meta.attach_within_ms),
                },
            );
        }
        if !s.writable.load(Ordering::SeqCst) {
            sh.tickets.lock().unwrap().remove(&ticket);
            sh.display.release_snapshot(&s.id, &meta.snapshot_id);
            return Err(stopped());
        }
        return Ok(json!({
            "snapshotId": meta.snapshot_id,
            "hostId": sh.hub.host_epoch,
            "displayId": meta.display_id,
            "layoutGeneration": meta.layout_generation,
            "region": {"x": meta.region.x, "y": meta.region.y, "w": meta.region.w, "h": meta.region.h},
            "width": meta.width,
            "height": meta.height,
            "stride": meta.stride,
            "encoding": meta.encoding.name(),
            "colorSpace": meta.color_space,
            "length": meta.length,
            "capturedAtMonotonicNs": meta.captured_at_monotonic_ns.to_string(),
            "sha256": meta.sha256,
            "ticket": ticket,
            "attachWithinMs": meta.attach_within_ms,
            "provider": meta.provider,
            "simulated": meta.simulated,
        }));
    }
    let r = sh.display.call(method, &s.id, &sh.approve, p);
    if method == "display.snapshotRelease"
        && let Some(sid) = p.get("snapshotId").and_then(Value::as_str)
    {
        sh.tickets.lock().unwrap().retain(|_, v| match &v.kind {
            TicketKind::Snapshot { snapshot_id } => !(v.session_id == s.id && snapshot_id == sid),
            TicketKind::Capture { .. } => true,
            #[cfg(feature = "audio")]
            TicketKind::Audio { .. } => true,
        });
    }
    // Stop wins: an image taken while the session was being stopped is dropped, never delivered.
    if !s.writable.load(Ordering::SeqCst) {
        return Err(stopped());
    }
    r
}

#[cfg(feature = "menu")]
fn menu_call(
    sh: &Arc<Shared>,
    session: &Option<Arc<Session>>,
    method: &str,
    p: &Value,
) -> Result<Value, RpcError> {
    let s = need_session(session)?;
    let _dialog_guard = if method == "menu.invoke" {
        Some(sh.dialog_gate.enter_suspendable("menu.invoke")?)
    } else {
        None
    };
    let cap = if method == "menu.list" {
        "menu.read"
    } else {
        "menu.invoke"
    };
    require(&s, cap, method)?;
    let stopped = || RpcError::new(ErrorCode::Stopped, method, "session stopped");
    if !s.writable.load(Ordering::SeqCst) {
        return Err(stopped());
    }
    let target_str = p
        .get("target")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            RpcError::new(ErrorCode::BadRequest, method, "missing string `target`")
                .reason("badParams")
        })?;
    let r = TargetRef(target_str.into());
    if !s.approved.lock().unwrap().contains(&r) {
        return Err(RpcError::new(
            ErrorCode::NotAuthorized,
            method,
            "target not approved for this session",
        )
        .reason("targetNotApproved")
        .next("targets.pick"));
    }
    let d = sh.hub.resolve(&s.id, &r)?;
    let mp = sh.desktop.menu.as_ref().ok_or_else(|| {
        RpcError::new(
            ErrorCode::Unsupported,
            method,
            "no menu provider in this host",
        )
        .reason("backendUnavailable")
    })?;

    #[allow(unused_mut)]
    let mut pid: Option<i32> = None;
    #[cfg(feature = "window")]
    if let Some(wp) = &sh.desktop.windows
        && let Ok(ws) = wp.windows()
        && let Some(w) = ws.into_iter().find(|w| w.id == d.id)
        && w.pid > 0
    {
        pid = Some(w.pid);
    }
    if pid.is_none()
        && let Some(v) = p.get("pid")
        && !v.is_null()
    {
        let n = v
            .as_i64()
            .filter(|&n| (1..=i32::MAX as i64).contains(&n))
            .ok_or_else(|| {
                RpcError::new(
                    ErrorCode::BadRequest,
                    method,
                    "`pid` must be a positive integer",
                )
                .reason("badParams")
            })?;
        pid = Some(n as i32);
    }
    let pid = match pid {
        Some(n) => n,
        None if mp.is_simulated() => 1,
        None => {
            return Err(RpcError::new(
                ErrorCode::Unsupported,
                method,
                "cannot determine target process pid for menu operation",
            )
            .reason("backendUnavailable"));
        }
    };

    match method {
        "menu.list" => {
            let max_depth = match p.get("maxDepth") {
                None | Some(Value::Null) => monio_native_core::menu::DEFAULT_MENU_DEPTH,
                Some(v) => v
                    .as_u64()
                    .filter(|&n| n >= 1)
                    .map(|n| n.min(monio_native_core::menu::MAX_MENU_DEPTH as u64) as usize)
                    .ok_or_else(|| {
                        RpcError::new(
                            ErrorCode::BadRequest,
                            "menu.list",
                            "`maxDepth` must be a positive integer",
                        )
                        .reason("badParams")
                    })?,
            };
            let res = mp.list_menus(pid, max_depth)?;
            if !s.writable.load(Ordering::SeqCst) {
                return Err(stopped());
            }
            Ok(json!({
                "target": r.0,
                "windowId": d.id,
                "pid": pid,
                "items": res.items,
                "provider": mp.name(),
                "simulated": res.simulated,
            }))
        }
        "menu.invoke" => {
            let path = monio_native_core::menu::parse_invoke_path(p.get("path"))?;
            let res = mp.invoke_menu(pid, &path)?;
            if !s.writable.load(Ordering::SeqCst) {
                return Err(stopped());
            }
            Ok(json!({
                "target": r.0,
                "windowId": d.id,
                "pid": pid,
                "invoked": res.invoked,
                "path": res.path,
                "title": res.title,
                "delivery": res.delivery,
                "provider": mp.name(),
                "simulated": res.simulated,
            }))
        }
        _ => unreachable!(),
    }
}

#[cfg(feature = "encode")]
fn encode_call(
    sh: &Arc<Shared>,
    session: &Option<Arc<Session>>,
    method: &str,
    p: &Value,
) -> Result<Value, RpcError> {
    let s = need_session(session)?;
    require(&s, "stream.encode", method)?;
    let stopped = || RpcError::new(ErrorCode::Stopped, method, "session stopped");
    if !s.writable.load(Ordering::SeqCst) {
        return Err(stopped());
    }
    match method {
        "encode.capabilities" => sh.encode.capabilities(),
        "encode.start" => {
            let source_window_id = if let Some(t) = p.get("target").filter(|v| !v.is_null()) {
                let target_str = t.as_str().ok_or_else(|| {
                    RpcError::new(ErrorCode::BadRequest, method, "`target` must be a string")
                        .reason("badParams")
                })?;
                let r = TargetRef(target_str.into());
                if !s.approved.lock().unwrap().contains(&r) {
                    return Err(RpcError::new(
                        ErrorCode::NotAuthorized,
                        method,
                        "target not approved for this session",
                    )
                    .reason("targetNotApproved")
                    .next("targets.pick"));
                }
                let d = sh.hub.resolve(&s.id, &r)?;
                Some(d.id)
            } else {
                None
            };
            let out = sh.encode.start_encoder_for_window(
                &s.id,
                &sh.hub.host_epoch,
                p,
                source_window_id,
            )?;
            if !s.writable.load(Ordering::SeqCst) {
                sh.encode.on_session_end(&s.id);
                return Err(stopped());
            }
            Ok(out)
        }
        "encode.pull" => sh.encode.pull(&s.id, p),
        "encode.keyframe" => sh.encode.request_keyframe(&s.id, p),
        "encode.stop" => sh.encode.stop(&s.id, p),
        "encode.state" => sh.encode.state(&s.id, p),
        _ => unreachable!(),
    }
}

#[cfg(feature = "scroll-capture")]
fn scroll_capture_call(
    sh: &Arc<Shared>,
    session: &Option<Arc<Session>>,
    p: &Value,
) -> Result<Value, RpcError> {
    let s = need_session(session)?;
    require(&s, "screen.scroll", "scroll.capture")?;
    let stopped = || RpcError::new(ErrorCode::Stopped, "scroll.capture", "session stopped");
    if !s.writable.load(Ordering::SeqCst) {
        return Err(stopped());
    }
    let target_str = p
        .get("target")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| {
            RpcError::new(
                ErrorCode::BadRequest,
                "scroll.capture",
                "missing string `target`",
            )
            .reason("badParams")
        })?;
    let r = TargetRef(target_str.into());
    if !s.approved.lock().unwrap().contains(&r) {
        return Err(RpcError::new(
            ErrorCode::NotAuthorized,
            "scroll.capture",
            "target not approved for this session",
        )
        .reason("targetNotApproved")
        .next("targets.pick"));
    }
    let d = sh.hub.resolve(&s.id, &r)?;
    let out = sh.scroll_capture.capture_window(&s.id, &r.0, &d.id, p)?;
    if !s.writable.load(Ordering::SeqCst) {
        return Err(stopped());
    }
    Ok(out)
}

#[cfg(feature = "record")]
fn record_caller(s: &Session) -> crate::record::Caller<'_> {
    crate::record::Caller {
        session: &s.id,
        caps: &s.caps,
        writable: &s.writable,
    }
}

#[cfg(any(feature = "input-hook", feature = "input-inject"))]
fn hook_caller(s: &Session) -> crate::input_hook::Caller<'_> {
    crate::input_hook::Caller {
        session: &s.id,
        caps: &s.caps,
        writable: &s.writable,
    }
}

/// Injection scope: a target approved for THIS session -> (native window id, size, screen origin when the window
/// group knows the frame).
#[cfg(feature = "input-inject")]
#[allow(clippy::type_complexity)]
fn inject_target(
    sh: &Shared,
    s: &Session,
    t: &str,
) -> Result<(String, [u32; 2], Option<[f64; 2]>), RpcError> {
    let r = TargetRef(t.into());
    if !s.approved.lock().unwrap().contains(&r) {
        return Err(RpcError::new(
            ErrorCode::NotAuthorized,
            "inputinject.send",
            "target not approved for this session",
        )
        .reason("targetNotApproved")
        .next("targets.pick"));
    }
    let d = sh.hub.resolve(&s.id, &r)?;
    #[allow(unused_mut)]
    let mut origin = None;
    #[cfg(feature = "window")]
    if let Some(w) = &sh.desktop.windows
        && let Ok(ws) = w.windows()
    {
        origin = ws
            .iter()
            .find(|w| w.id == d.id)
            .map(|w| [w.frame[0], w.frame[1]]);
    }
    Ok((d.id, d.size, origin))
}

#[cfg(feature = "trajectory")]
fn traj_caller(s: &Session) -> crate::trajectory::Caller<'_> {
    crate::trajectory::Caller {
        session: &s.id,
        caps: &s.caps,
        writable: &s.writable,
    }
}

/// `dispatch` with the trajectory hooks around it. While no trajectory is active on the host (the default) this is
/// one atomic load and a plain `dispatch`: nothing is cloned, recorded or written.
#[cfg(feature = "trajectory")]
#[allow(clippy::too_many_arguments)]
fn traj_dispatch(
    sh: &Arc<Shared>,
    peer_info: &crate::peer::PeerInfo,
    method: &str,
    p: Value,
    authed: &mut bool,
    session: &mut Option<Arc<Session>>,
    challenge: &mut Option<String>,
    client_ver: &mut Option<(u32, u32)>,
    conn_key: &mut Option<String>,
    in_batch: bool,
) -> Result<Value, RpcError> {
    let watched = session
        .clone()
        .filter(|_| sh.traj.watching() && crate::trajectory::observed(method));
    let Some(s) = watched else {
        return dispatch(
            sh, peer_info, method, p, authed, session, challenge, client_ver, conn_key, in_batch,
        );
    };
    sh.traj.gate(&s.id, method)?;
    let params = p.clone();
    let res = dispatch(
        sh, peer_info, method, p, authed, session, challenge, client_ver, conn_key, in_batch,
    );
    sh.traj.after(
        &s.id,
        method,
        &params,
        &res,
        &TrajEnv {
            sh: sh.as_ref(),
            s: &s,
        },
    );
    res
}

/// What the trajectory hook may look up about the calling session: element tokens, approvals, and the latest frame
/// of one of ITS subscriptions (only when that subscription shows the given target).
#[cfg(feature = "trajectory")]
struct TrajEnv<'a> {
    sh: &'a Shared,
    s: &'a Session,
}

#[cfg(feature = "trajectory")]
impl crate::trajectory::TurnEnv for TrajEnv<'_> {
    fn element(&self, token: &str) -> Option<(String, monio_native_core::trajectory::ElementInfo)> {
        #[cfg(feature = "ui-tree")]
        {
            let r = self.sh.snapshots.resolve(&self.s.id, token).ok()?;
            Some((
                r.target,
                monio_native_core::trajectory::ElementInfo {
                    role: r.element.role,
                    label: r.element.label,
                    secure: r.element.secure.is_protected(),
                },
            ))
        }
        #[cfg(not(feature = "ui-tree"))]
        {
            let _ = token;
            None
        }
    }
    fn approved(&self, target: &str) -> bool {
        self.s
            .approved
            .lock()
            .unwrap()
            .contains(&TargetRef(target.into()))
    }
    fn can_screenshot(&self) -> bool {
        self.s.caps.contains("screen.read")
    }
    fn frame(&self, sub: &str, target: &str) -> Option<(String, Arc<[u8]>)> {
        if self.sh.hub.session_of(sub).as_deref() != Some(&self.s.id) {
            return None;
        }
        let (meta, bytes) = self.sh.hub.subscription(sub)?.latest()?;
        (meta.target.0 == target).then_some((meta.format, bytes))
    }
}

#[cfg(feature = "ui-tree")]
fn insert_ui_element_fields(
    o: &mut serde_json::Map<String, Value>,
    e: &monio_native_core::uitree::UiElement,
) {
    let protected = e.secure.is_protected();
    o.insert("depth".into(), json!(e.depth));
    o.insert("role".into(), json!(e.role));
    o.insert("label".into(), json!(e.label));
    o.insert(
        "value".into(),
        if protected {
            Value::Null
        } else {
            json!(e.value)
        },
    );
    o.insert(
        "frame".into(),
        json!({"x": e.frame[0], "y": e.frame[1], "w": e.frame[2], "h": e.frame[3]}),
    );
    o.insert("actionable".into(), json!(e.actionable));
    o.insert("secure".into(), json!(protected));
    o.insert("secureState".into(), json!(e.secure));
    if let Some(sr) = &e.subrole {
        o.insert("subrole".into(), json!(sr));
    }
    if !e.actions.is_empty() {
        o.insert("actions".into(), json!(e.actions));
    }
    if !protected && let Some(settable) = e.settable {
        o.insert("settable".into(), json!(settable));
    }
    if let Some(focused) = e.focused {
        o.insert("focused".into(), json!(focused));
    }
    if let Some(selected) = e.selected {
        o.insert("selected".into(), json!(selected));
    }
    if !protected && let Some(url) = &e.url {
        o.insert("url".into(), json!(url));
    }
}

/// `input.act`: one background action in ONE window approved for this session. Order of checks: capability, stop,
/// op, element token (stale/unknown) or target, window approval, live window, secure field, parameters, cursor
/// mode, provider. The provider refuses (never prompts) without Accessibility; `allowForeground` is honoured only
/// together with the capability `input.control.foreground`.
///
/// `cursorMode` (optional): `background` (today's behaviour), `virtual` (the action stays in the background and its
/// location is written into this session's virtual-pointer recording; refused `noVirtualRecording` without one) or
/// `foreground` (needs `input.control.foreground`; the provider moves the real pointer along an eased path and
/// checks the window is frontmost before each event). Absent: `virtual` while this session owns a live
/// virtual-pointer recording, else `background`. Op `move` needs `virtual` or `foreground`.
#[cfg(feature = "input-control")]
fn input_act(
    sh: &Arc<Shared>,
    session: &Option<Arc<Session>>,
    p: &Value,
) -> Result<Value, RpcError> {
    use monio_native_core::input::{
        Action, ElementRef, MAX_INPUT_TEXT, MODIFIERS, OPS, secure_field,
    };
    let s = need_session(session)?;
    let _dialog_guard = sh.dialog_gate.enter_suspendable("input.act")?;
    require(&s, "input.control", "input.act")?;
    let stopped = || {
        RpcError::new(
            ErrorCode::Stopped,
            "input.act",
            "session stopped; nothing dispatched",
        )
    };
    if !s.writable.load(Ordering::SeqCst) {
        return Err(stopped());
    }
    let bad = |m: &str| RpcError::new(ErrorCode::BadRequest, "input.act", m);
    let op = param(p, "op")?.to_string();
    if !OPS.contains(&op.as_str()) {
        return Err(bad("op must be click|drag|scroll|type|key|set_value|move"));
    }
    let element = match p.get("elementToken").and_then(Value::as_str) {
        Some(tok) => Some(sh.snapshots.resolve(&s.id, tok).map_err(|mut e| {
            e.stage = "input.act".into();
            e
        })?),
        None => None,
    };
    let target = match (&element, p.get("target").and_then(Value::as_str)) {
        (Some(e), Some(t)) if t != e.target => {
            return Err(RpcError::new(
                ErrorCode::NotAuthorized,
                "input.act",
                "element does not belong to this window",
            )
            .reason("elementOutsideWindow"));
        }
        (Some(e), _) => TargetRef(e.target.clone()),
        (None, Some(t)) => TargetRef(t.into()),
        (None, None) => return Err(bad("target or elementToken is required")),
    };
    if !s.approved.lock().unwrap().contains(&target) {
        return Err(RpcError::new(
            ErrorCode::NotAuthorized,
            "input.act",
            "window not approved for this session",
        )
        .next("targets.pick"));
    }
    let d = sh.hub.resolve(&s.id, &target)?;
    if element
        .as_ref()
        .is_some_and(|e| e.element.secure.is_protected())
        && matches!(op.as_str(), "type" | "set_value")
    {
        return Err(secure_field());
    }
    let num = |k: &str| p.get(k).and_then(Value::as_f64);
    let pt = |x: &str, y: &str| num(x).zip(num(y)).map(|(a, b)| [a, b]);
    let text = |k: &str| -> Result<Option<String>, RpcError> {
        match p.get(k).and_then(Value::as_str) {
            Some(t) if t.chars().count() > MAX_INPUT_TEXT => Err(bad("text too long")),
            t => Ok(t.map(String::from)),
        }
    };
    let modifiers: Vec<String> = match p.get("modifiers") {
        None => vec![],
        Some(v) => serde_json::from_value(v.clone())
            .map_err(|_| bad("modifiers must be a string array"))?,
    };
    if modifiers.iter().any(|m| !MODIFIERS.contains(&m.as_str())) {
        return Err(bad("modifiers: cmd|shift|alt|ctrl|fn"));
    }
    let a = Action {
        op: op.clone(),
        window_id: d.id.clone(),
        element: element.as_ref().map(|e| ElementRef {
            index: e.index,
            max_depth: e.max_depth,
            element: e.element.clone(),
        }),
        point: pt("x", "y"),
        to: pt("toX", "toY"),
        button: p
            .get("button")
            .and_then(Value::as_str)
            .unwrap_or("left")
            .to_string(),
        count: p.get("count").and_then(Value::as_u64).unwrap_or(1) as u32,
        text: text("text")?,
        key: p.get("key").and_then(Value::as_str).map(String::from),
        modifiers,
        delta: [num("dx").unwrap_or(0.0), num("dy").unwrap_or(0.0)],
        value: text("value")?,
        foreground_allowed: p.get("allowForeground").and_then(Value::as_bool) == Some(true)
            && s.caps.contains("input.control.foreground"),
        foreground: false,
    };
    let mut a = a;
    if !matches!(a.button.as_str(), "left" | "right") || !(1..=2).contains(&a.count) {
        return Err(bad("button left|right, count 1|2"));
    }
    match op.as_str() {
        "type" if a.text.is_none() => return Err(bad("type needs text")),
        "set_value" if a.value.is_none() || a.element.is_none() => {
            return Err(bad("set_value needs elementToken and value"));
        }
        "key"
            if a.key
                .as_deref()
                .is_none_or(|k| k.is_empty() || k.len() > 32) =>
        {
            return Err(bad("key needs a key name"));
        }
        "move" if a.element.is_none() && a.point.is_none() => {
            return Err(bad("move needs elementToken or x,y"));
        }
        _ => {}
    }
    let ip = sh.desktop.input.as_ref().ok_or_else(|| {
        RpcError::new(
            ErrorCode::Unsupported,
            "input.act",
            "no input provider in this host",
        )
        .reason("backendUnavailable")
    })?;
    let mode = cursor_mode(sh, &s, p, ip.as_ref())?;
    if p.get("allowForeground").and_then(Value::as_bool) == Some(true) && !foreground_enabled(sh) {
        return Err(RpcError::new(
            ErrorCode::Unsupported,
            "input.act",
            FOREGROUND_RELEASE_DISABLED_MSG,
        )
        .reason("foregroundModeUnsupported"));
    }
    match mode {
        CursorMode::Foreground => a.foreground = true,
        // Virtual: the action itself stays in the background, never the foreground fallback.
        CursorMode::Virtual => a.foreground_allowed = false,
        CursorMode::Background if op == "move" => {
            return Err(RpcError::new(
                ErrorCode::BadRequest,
                "input.act",
                "move needs cursorMode virtual or foreground",
            )
            .reason("moveNeedsCursorMode"));
        }
        CursorMode::Background => {}
    }
    // Where the action lands in global points, for a virtual-pointer recording (element centre, or the window's
    // origin plus the window-relative point). Only pointer ops: never text or keys.
    let frame = window_frame(sh, &d.id);
    if op == "move"
        && a.element.is_none()
        && let (Some([x, y]), Some(f)) = (a.point, frame)
        && !(x >= 0.0 && y >= 0.0 && x < f[2] && y < f[3])
    {
        return Err(monio_native_core::input::outside_window());
    }
    #[cfg(feature = "record")]
    let virtual_action = (mode == CursorMode::Virtual
        && matches!(op.as_str(), "click" | "drag" | "scroll" | "move"))
    .then(|| virtual_action(&a, frame))
    .flatten();
    // Last checks before dispatch: stop wins, and the window must still be the approved one.
    if !s.writable.load(Ordering::SeqCst) {
        return Err(stopped());
    }
    sh.hub.resolve(&s.id, &target)?;
    #[cfg(feature = "cursor")]
    {
        let elem_pt = element.as_ref().and_then(|e| {
            let f = e.element.frame;
            (f[2] > 0.0 || f[3] > 0.0).then_some((f[0] + f[2] / 2.0, f[1] + f[3] / 2.0))
        });
        let win_origin = || -> Option<[f64; 2]> {
            #[cfg(feature = "window")]
            if let Some(w) = &sh.desktop.windows
                && let Ok(ws) = w.windows()
            {
                return ws
                    .iter()
                    .find(|w| w.id == d.id)
                    .map(|w| [w.frame[0], w.frame[1]]);
            }
            None
        };
        let origin = if elem_pt.is_none() || (a.point.is_some() && a.to.is_some()) {
            win_origin()
        } else {
            None
        };
        let start_pt = elem_pt.or_else(|| {
            a.point.map(|[rx, ry]| match origin {
                Some([wx, wy]) => (wx + rx, wy + ry),
                None => (rx, ry),
            })
        });
        let to_pt = a.to.map(|[tx, ty]| match origin {
            Some([wx, wy]) => (wx + tx, wy + ty),
            None => (tx, ty),
        });
        if let Some((gx, gy)) = start_pt {
            sh.cursor.auto_show_for_input(&s.id, &op, gx, gy, to_pt);
        }
    }
    // A virtual move reaches no app: nothing is dispatched, only the recording sees it.
    let (dmode, deffect) = if mode == CursorMode::Virtual && op == "move" {
        ("virtual".to_string(), "none".to_string())
    } else {
        let del = ip.act(&a)?;
        (del.mode, del.effect)
    };
    let mut out = json!({"op": op, "target": target.0, "elementToken": p.get("elementToken"),
        "delivery": {"mode": dmode, "effect": deffect},
        "provider": ip.name(), "simulated": ip.is_simulated()});
    if p.get("cursorMode").is_some() || mode != CursorMode::Background {
        out["cursorMode"] = json!(mode.as_str());
    }
    // After the action succeeded: written only into recordings this session owns that show this window.
    #[cfg(feature = "record")]
    if mode == CursorMode::Virtual && matches!(op.as_str(), "click" | "drag" | "scroll" | "move") {
        out["track"] = json!(match &virtual_action {
            None => "noGeometry",
            Some(va) => sh.record.virtual_pointer(&s.id, &d.id, va),
        });
    }
    Ok(out)
}

/// `input.act` cursor mode (see `input_act`).
#[cfg(feature = "input-control")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum CursorMode {
    Background,
    Virtual,
    Foreground,
}

#[cfg(feature = "input-control")]
impl CursorMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Background => "background",
            Self::Virtual => "virtual",
            Self::Foreground => "foreground",
        }
    }
}

/// Resolves `cursorMode` for this call; refusals dispatch nothing.
#[cfg(feature = "input-control")]
fn cursor_mode(
    sh: &Arc<Shared>,
    s: &Session,
    p: &Value,
    ip: &dyn monio_native_core::input::InputProvider,
) -> Result<CursorMode, RpcError> {
    #[cfg(feature = "record")]
    let owns_virtual = || sh.record.owns_virtual(&s.id);
    #[cfg(not(feature = "record"))]
    let owns_virtual = || {
        let _ = (sh, &s.id);
        false
    };
    match p.get("cursorMode") {
        None | Some(Value::Null) => Ok(if owns_virtual() {
            CursorMode::Virtual
        } else {
            CursorMode::Background
        }),
        Some(Value::String(m)) if m == "background" => Ok(CursorMode::Background),
        Some(Value::String(m)) if m == "virtual" => {
            if owns_virtual() {
                Ok(CursorMode::Virtual)
            } else {
                Err(RpcError::new(
                    ErrorCode::Conflict,
                    "input.act",
                    "cursorMode virtual needs a live recording of this session with pointer virtual",
                )
                .reason("noVirtualRecording")
                .next("record.start"))
            }
        }
        Some(Value::String(m)) if m == "foreground" => {
            if !foreground_enabled(sh) {
                return Err(RpcError::new(
                    ErrorCode::Unsupported,
                    "input.act",
                    FOREGROUND_RELEASE_DISABLED_MSG,
                )
                .reason("foregroundModeUnsupported"));
            }
            if !s.caps.contains("input.control.foreground") {
                return Err(RpcError::new(
                    ErrorCode::NotAuthorized,
                    "input.act",
                    "capability input.control.foreground was not granted to this session",
                )
                .reason("notGranted")
                .next("session.open"));
            }
            if !ip.supports_foreground_mode() {
                return Err(RpcError::new(
                    ErrorCode::Unsupported,
                    "input.act",
                    "this input provider has no foreground mode",
                )
                .reason("foregroundModeUnsupported"));
            }
            Ok(CursorMode::Foreground)
        }
        _ => Err(RpcError::new(
            ErrorCode::BadRequest,
            "input.act",
            "cursorMode must be background, virtual or foreground",
        )
        .reason("badParams")),
    }
}

/// Global frame (x, y, w, h in points) of a native window, from the window provider; None without one.
#[cfg(feature = "input-control")]
fn window_frame(sh: &Arc<Shared>, id: &str) -> Option<[f64; 4]> {
    #[cfg(feature = "window")]
    if let Some(w) = &sh.desktop.windows
        && let Ok(ws) = w.windows()
    {
        return ws.iter().find(|w| w.id == id).map(|w| w.frame);
    }
    let _ = (sh, id);
    None
}

/// The location part of an action, in global points: element centre, or window origin plus the window-relative
/// point (drag end likewise). None when the window frame is unknown for a pixel action.
#[cfg(all(feature = "input-control", feature = "record"))]
fn virtual_action(
    a: &monio_native_core::input::Action,
    frame: Option<[f64; 4]>,
) -> Option<monio_native_core::record::VirtualPointerAction> {
    let g = |[x, y]: [f64; 2]| frame.map(|f| [f[0] + x, f[1] + y]);
    let at = match (&a.element, a.point) {
        (Some(e), _) if e.element.frame[2] > 0.0 || e.element.frame[3] > 0.0 => {
            let f = e.element.frame;
            Some([f[0] + f[2] / 2.0, f[1] + f[3] / 2.0])
        }
        (_, Some(p)) => g(p),
        _ => None,
    }?;
    let to = match a.to {
        Some(q) => Some(g(q)?),
        None => None,
    };
    Some(monio_native_core::record::VirtualPointerAction {
        op: match a.op.as_str() {
            "click" => "click",
            "drag" => "drag",
            "scroll" => "scroll",
            _ => "move",
        },
        at,
        to,
        button: if a.button == "right" { "right" } else { "left" },
        count: a.count.clamp(1, 2),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn oversize_reply_becomes_resource_limit_not_a_dropped_connection() {
        let (mut a, mut b) = transport::test_pair().unwrap();
        let big = json!({"x": "y".repeat(MAX_FRAME)});
        assert!(reply(&mut a, &json!("1"), Ok(big)));
        let raw = wire::read_frame(&mut b).unwrap().unwrap();
        let v: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(v["error"]["data"]["code"], "resourceLimit");
        assert_eq!(v["id"], "1");
    }

    #[cfg(windows)]
    #[test]
    fn windows_running_host_stops_when_accept_returns_connection_aborted() {
        let rt = std::env::temp_dir().join(format!("monio-srv-ca-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&rt);
        let h = start(
            HostConfig {
                runtime_dir: rt.clone(),
                approve: Approve::All,
                granted_capabilities: vec!["screen.read".into()],
                token: None,
                preauth_ms: 0,
                lease_ms: 0,
                session_policy: None,
                target_policy: None,
                require_challenge: true,
                peer_requirement: None,
            },
            monio_native_core::capture::SyntheticProvider::lab(Duration::from_millis(5)),
        )
        .unwrap();

        let mut c = monio_native_client::Client::connect(&rt, "srv-ca").unwrap();
        c.open_session().unwrap();
        assert!(rt.join("host.endpoint").exists());
        assert!(rt.join("host.token").exists());

        let transport::LockKind::Win(w) = &h._lock.0;
        let core_ref = w.pool_lock.as_ref().unwrap().core().clone();
        // Trigger ConnectionAborted in accept() while RunningHost is still held.
        core_ref.set_test_panic_while_running(true);

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while (rt.join("host.endpoint").exists() || rt.join("host.token").exists())
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !rt.join("host.endpoint").exists(),
            "host.endpoint must be removed when accept returns ConnectionAborted"
        );
        assert!(
            !rt.join("host.token").exists(),
            "host.token must be removed when accept returns ConnectionAborted"
        );
        assert!(c.targets().is_err(), "active client stream must close");
        assert_eq!(core_ref.open_handle_count(), 48);

        h.shutdown();
        assert_eq!(core_ref.open_handle_count(), 0);
        let _ = std::fs::remove_dir_all(&rt);
    }

    #[cfg(windows)]
    #[test]
    fn windows_running_host_shutdown_is_bounded_when_pool_thread_stalls() {
        let rt = std::env::temp_dir().join(format!("monio-srv-stall-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&rt);
        let mut h = start(
            HostConfig {
                runtime_dir: rt.clone(),
                approve: Approve::All,
                granted_capabilities: vec!["screen.read".into()],
                token: None,
                preauth_ms: 0,
                lease_ms: 0,
                session_policy: None,
                target_policy: None,
                require_challenge: true,
                peer_requirement: None,
            },
            monio_native_core::capture::SyntheticProvider::lab(Duration::from_millis(5)),
        )
        .unwrap();

        let (stall_tx, stall_rx) = std::sync::mpsc::channel();
        let transport::LockKind::Win(w) = &mut h._lock.0;
        let pl = w.pool_lock.as_mut().unwrap();
        pl.set_join_timeout(Duration::from_millis(150));
        pl.core().set_test_stall_before_park_rx(stall_rx);
        let core_ref = pl.core().clone();

        let t0 = std::time::Instant::now();
        h.shutdown();
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "RunningHost::shutdown hung for {:?}",
            t0.elapsed()
        );
        assert!(!rt.join("host.endpoint").exists());
        assert!(!rt.join("host.token").exists());
        assert!(core_ref.test_join_timed_out());
        assert_eq!(core_ref.open_handle_count(), 48);

        // Lock file must still be held (second host start in same dir fails with AddrInUse).
        let err = start(
            HostConfig {
                runtime_dir: rt.clone(),
                approve: Approve::None,
                granted_capabilities: vec![],
                token: None,
                preauth_ms: 0,
                lease_ms: 0,
                session_policy: None,
                target_policy: None,
                require_challenge: false,
                peer_requirement: None,
            },
            monio_native_core::capture::SyntheticProvider::lab(Duration::from_millis(5)),
        )
        .err()
        .expect("host.lock must remain locked while pool thread is wedged");
        assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);

        let _ = stall_tx.send(());
    }

    #[cfg(windows)]
    #[ignore = "child-process helper invoked by windows_t_shut_5_real_start_token_fail_and_second_process_race"]
    #[test]
    fn windows_t_shut_5_squatter_helper() {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows::Win32::Storage::FileSystem::{
            FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX,
        };
        use windows::Win32::System::Pipes::{
            CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
            PIPE_WAIT,
        };
        use windows::core::PCWSTR;

        let try_create = |pipe_name: &str, first: bool| -> bool {
            let w: Vec<u16> = OsStr::new(pipe_name).encode_wide().chain(Some(0)).collect();
            let mut mode = FILE_FLAG_OVERLAPPED | PIPE_ACCESS_DUPLEX;
            if first {
                mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
            }
            let h = unsafe {
                CreateNamedPipeW(
                    PCWSTR(w.as_ptr()),
                    mode,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    48,
                    64 * 1024,
                    64 * 1024,
                    0,
                    None,
                )
            };
            if h == INVALID_HANDLE_VALUE {
                false
            } else {
                unsafe {
                    let _ = CloseHandle(h);
                }
                true
            }
        };

        let ep = PathBuf::from(std::env::var("MONIO_TSHUT5_EP").unwrap());
        let ready = PathBuf::from(std::env::var("MONIO_TSHUT5_READY").unwrap());
        let stop = PathBuf::from(std::env::var("MONIO_TSHUT5_STOP").unwrap());
        let out = std::env::var("MONIO_TSHUT5_OUT").unwrap();
        std::fs::write(&ready, b"ready").unwrap();

        let mut attempts = 0u64;
        let mut violations = 0u64;
        while !stop.exists() {
            let Ok(raw) = std::fs::read(&ep) else {
                std::thread::yield_now();
                continue;
            };
            let Ok(v) = serde_json::from_slice::<Value>(&raw) else {
                continue;
            };
            let Some(pipe_name) = v.get("pipe").and_then(|p| p.as_str()) else {
                continue;
            };
            let a_ok = try_create(pipe_name, true);
            let b_ok = try_create(pipe_name, false);
            if std::fs::read(&ep).ok().as_deref() == Some(raw.as_slice()) {
                attempts += 1;
                if a_ok || b_ok {
                    violations += 1;
                }
            }
        }
        std::fs::write(&out, format!("{attempts} {violations}")).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_t_shut_5_real_start_token_fail_and_second_process_race() {
        let w = std::env::temp_dir().join(format!("monio-srv-tshut5-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&w);
        let rt = w.join("rt");
        std::fs::create_dir_all(rt.join("host.token.tmp")).unwrap();

        let ep = rt.join("host.endpoint");
        let ready = w.join("ready.flag");
        let stop = w.join("stop.flag");
        let out = w.join("out.txt");

        let exe = std::env::current_exe().unwrap();
        let mut child = std::process::Command::new(&exe)
            .args([
                "--ignored",
                "--exact",
                "server::tests::windows_t_shut_5_squatter_helper",
                "--nocapture",
            ])
            .env("MONIO_TSHUT5_EP", &ep)
            .env("MONIO_TSHUT5_READY", &ready)
            .env("MONIO_TSHUT5_STOP", &stop)
            .env("MONIO_TSHUT5_OUT", &out)
            .spawn()
            .unwrap();

        let dl = std::time::Instant::now() + Duration::from_secs(5);
        while !ready.exists() && std::time::Instant::now() < dl {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ready.exists(), "tshut5 squatter helper ready timeout");

        // Hold host.endpoint published for 250 ms before write_token_file fails, across 3 rounds,
        // so the second process reliably hammers (a) FIRST_PIPE_INSTANCE and (b) ordinary 48.
        crate::transport::windows_wire::set_test_pre_token_pause_ms(250);
        for _ in 0..3 {
            let err = start(
                HostConfig {
                    runtime_dir: rt.clone(),
                    approve: Approve::All,
                    granted_capabilities: vec!["screen.read".into()],
                    token: None,
                    preauth_ms: 0,
                    lease_ms: 0,
                    session_policy: None,
                    target_policy: None,
                    require_challenge: true,
                    peer_requirement: None,
                },
                monio_native_core::capture::SyntheticProvider::lab(Duration::from_millis(5)),
            )
            .err()
            .expect("start() must fail when host.token.tmp is blocked");
            assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
            assert!(!ep.exists());
            assert!(!rt.join("host.token").exists());
        }
        crate::transport::windows_wire::set_test_pre_token_pause_ms(0);

        std::fs::write(&stop, b"stop").unwrap();
        assert!(child.wait().unwrap().success());
        let txt = std::fs::read_to_string(&out).unwrap();
        let nums: Vec<u64> = txt.split_whitespace().map(|s| s.parse().unwrap()).collect();
        println!(
            "T-SHUT-5(server): attempts={} violations={}",
            nums[0], nums[1]
        );
        assert!(
            nums[0] >= 20,
            "T-SHUT-5 squatter must observe >= 20 real races while host.endpoint existed, got {}",
            nums[0]
        );
        assert_eq!(
            nums[1], 0,
            "T-SHUT-5 squatter succeeded while host.endpoint existed"
        );

        std::fs::remove_dir(rt.join("host.token.tmp")).unwrap();
        let h = start(
            HostConfig {
                runtime_dir: rt.clone(),
                approve: Approve::All,
                granted_capabilities: vec!["screen.read".into()],
                token: None,
                preauth_ms: 0,
                lease_ms: 0,
                session_policy: None,
                target_policy: None,
                require_challenge: true,
                peer_requirement: None,
            },
            monio_native_core::capture::SyntheticProvider::lab(Duration::from_millis(5)),
        )
        .unwrap();
        assert!(monio_native_client::Client::connect(&rt, "tshut5-ok").is_ok());
        h.shutdown();
        let _ = std::fs::remove_dir_all(&w);
    }

    #[cfg(windows)]
    #[test]
    fn windows_ws5b_data_channel_tickets_bind_peer_pid_and_enforce_single_use() {
        let rt = std::env::temp_dir().join(format!("monio-srv-ws5b-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&rt);
        let h = start(
            HostConfig {
                runtime_dir: rt.clone(),
                approve: Approve::All,
                granted_capabilities: vec!["screen.read".into(), "audio.system".into()],
                token: None,
                preauth_ms: 0,
                lease_ms: 0,
                session_policy: None,
                target_policy: None,
                require_challenge: true,
                peer_requirement: None,
            },
            monio_native_core::capture::SyntheticProvider::lab(Duration::from_millis(5)),
        )
        .unwrap();

        let my_pid = std::process::id() as i32;
        let mut c = monio_native_client::Client::connect(&rt, "ws5b-check").unwrap();
        c.open_session_with(&[
            "metadata.list",
            "target.select",
            "screen.read",
            "audio.system",
        ])
        .unwrap();
        let t = c.targets().unwrap().remove(0).target;
        c.pick(&t).unwrap();
        let sub = c.subscribe(&t, 30).unwrap();

        // 1) Forged ticket is refused as NotAuthorized.
        let e_forged =
            monio_native_client::DataChannel::attach(&rt.join("host.sock"), "forged", 1024)
                .err()
                .unwrap();
        assert!(matches!(
            e_forged,
            monio_native_client::ClientError::Rpc(ref r) if r.code == ErrorCode::NotAuthorized
        ));

        // 2) Ticket minted over Windows named pipe records kernel-observed client PID.
        let t1 = c
            .call("capture.dataChannel", json!({"subscription": sub}))
            .unwrap()["ticket"]
            .as_str()
            .unwrap()
            .to_string();
        {
            let guard = h.shared.tickets.lock().unwrap();
            let entry = guard.get(&t1).expect("ticket stored");
            assert_eq!(entry.owner_pid, Some(my_pid));
        }

        // 3) Negative control: wrong owner_pid returns peerMismatch and does NOT burn the ticket.
        {
            let mut guard = h.shared.tickets.lock().unwrap();
            guard.get_mut(&t1).unwrap().owner_pid = Some(my_pid.wrapping_add(1));
        }
        let e_pid =
            monio_native_client::DataChannel::attach(&rt.join("host.sock"), &t1, 64 * 1024 * 1024)
                .err()
                .unwrap();
        assert!(matches!(
            e_pid,
            monio_native_client::ClientError::Rpc(ref r)
                if r.code == ErrorCode::NotAuthorized && r.reason.as_deref() == Some("peerMismatch")
        ));
        assert!(
            h.shared.tickets.lock().unwrap().contains_key(&t1),
            "peerMismatch must not consume the legitimate client's ticket"
        );

        // 4) Negative control: expired ticket is refused as NotAuthorized.
        let t_exp = c
            .call("capture.dataChannel", json!({"subscription": sub}))
            .unwrap()["ticket"]
            .as_str()
            .unwrap()
            .to_string();
        {
            let mut guard = h.shared.tickets.lock().unwrap();
            guard.get_mut(&t_exp).unwrap().expires_at =
                std::time::Instant::now() - Duration::from_secs(1);
        }
        let e_exp = monio_native_client::DataChannel::attach(
            &rt.join("host.sock"),
            &t_exp,
            64 * 1024 * 1024,
        )
        .err()
        .unwrap();
        assert!(matches!(
            e_exp,
            monio_native_client::ClientError::Rpc(ref r) if r.code == ErrorCode::NotAuthorized
        ));

        // 5) Restore real owner_pid: attach succeeds with connKey proof, streams a frame, and double-attach fails.
        {
            let mut guard = h.shared.tickets.lock().unwrap();
            guard.get_mut(&t1).unwrap().owner_pid = Some(my_pid);
        }
        let p1 = monio_native_core::protocol::proof(c.conn_key(), "capture", &[&sub, &t1]);
        let mut ch = monio_native_client::DataChannel::attach_with_proof(
            &rt.join("host.sock"),
            "capture",
            &sub,
            &t1,
            &p1,
            64 * 1024 * 1024,
        )
        .expect("matching PID and connKey proof attaches cleanly");
        let (meta, bytes) = ch.next(2000, None, false).unwrap();
        assert!(meta.seq >= 1 && !bytes.is_empty());

        let e_dup = monio_native_client::DataChannel::attach_with_proof(
            &rt.join("host.sock"),
            "capture",
            &sub,
            &t1,
            &p1,
            64 * 1024 * 1024,
        )
        .err()
        .unwrap();
        assert!(matches!(
            e_dup,
            monio_native_client::ClientError::Rpc(ref r) if r.code == ErrorCode::NotAuthorized
        ));

        #[cfg(feature = "audio")]
        {
            let asub = c.call("audio.subscribe", json!({})).unwrap()["subscription"]
                .as_str()
                .unwrap()
                .to_string();
            let t2 = c
                .call("audio.dataChannel", json!({"subscription": asub}))
                .unwrap()["ticket"]
                .as_str()
                .unwrap()
                .to_string();
            assert_eq!(
                h.shared.tickets.lock().unwrap().get(&t2).unwrap().owner_pid,
                Some(my_pid)
            );
        }

        h.shutdown();
        let _ = std::fs::remove_dir_all(&rt);
    }

    #[cfg(unix)]
    #[test]
    fn unix_transient_connection_aborted_does_not_stop_host() {
        let rt = std::env::temp_dir().join(format!("m-ca-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&rt);
        let (socket, mut lock) = transport::prepare_endpoint(&rt).unwrap();
        let token = "t".repeat(40);
        let token_path = rt.join("host.token");
        let listener = transport::bind_listener(&mut lock, &socket).unwrap();
        transport::write_token_file(&rt, &token_path, &token).unwrap();

        let hub = Hub::new(monio_native_core::capture::SyntheticProvider::lab(
            Duration::from_millis(5),
        ));
        let shared = Arc::new(Shared {
            streams: Mutex::new(HashMap::new()),
            next_conn: AtomicU64::new(1),
            hub: hub.clone(),
            token,
            approve: Approve::All,
            host_caps: vec!["screen.read".into()],
            #[cfg(feature = "input-control")]
            foreground_enabled: AtomicBool::new(cfg!(debug_assertions)),
            policy: None,
            target_policy: None,
            dialog_gate: Arc::new(crate::approval::DialogGate::new()),
            limiter: crate::approval::ApprovalLimiter::new(),
            deadlines: Mutex::new(Vec::new()),
            tickets: Mutex::new(HashMap::new()),
            require_challenge: true,
            peer_requirement: None,
            peer_anchor: crate::peer::PeerAnchor::default(),
            lease: Duration::from_secs(60),
            preauth: Duration::from_secs(10),
            sessions: Mutex::new(HashMap::new()),
            probe: Box::new(SyntheticProbe {
                granted: vec!["screen.read".into()],
            }),
            conns: AtomicU64::new(0),
            counters: Mutex::new(HashMap::new()),
            desktop: DesktopBackends::default(),
            #[cfg(feature = "ui-tree")]
            snapshots: monio_native_core::uitree::SnapshotStore::with_prefix(&hub.host_epoch),
            #[cfg(feature = "display")]
            display: crate::display::DisplayHost::new(None),
            #[cfg(feature = "record")]
            record: crate::record::RecordHost::new(None),
            #[cfg(feature = "trajectory")]
            traj: crate::trajectory::TrajHost::new(None),
            #[cfg(feature = "record")]
            minted_recordings: Mutex::new(HashSet::new()),
            #[cfg(any(feature = "input-hook", feature = "input-inject"))]
            hook: crate::input_hook::InputHookHost::new(None),
            #[cfg(feature = "cursor")]
            cursor: crate::cursor::CursorHost::new(None),
            #[cfg(feature = "annotation")]
            annotation: crate::annotation::AnnotationHost::new(None),
            #[cfg(feature = "encode")]
            encode: crate::encode::EncodeHost::new(None),
            #[cfg(feature = "scroll-capture")]
            scroll_capture: crate::scroll_capture::ScrollCaptureHost::new(None),
            #[cfg(feature = "obs")]
            obs: crate::obs::ObsHost::new(false),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel::<std::io::Result<Stream>>();
        let tx_real = tx.clone();
        let stop_fwd = stop.clone();
        std::thread::spawn(move || {
            for item in listener.incoming() {
                if stop_fwd.load(Ordering::SeqCst) {
                    break;
                }
                if tx_real.send(item).is_err() {
                    break;
                }
            }
        });

        let sh_acc = shared.clone();
        let stop_acc = stop.clone();
        let sock_acc = socket.clone();
        let tok_acc = token_path.clone();
        let accept_th = std::thread::spawn(move || {
            accept_loop(rx.into_iter(), sh_acc, stop_acc, sock_acc, tok_acc);
        });
        let host = RunningHost {
            socket,
            token_path,
            hub,
            shared,
            stop,
            thread: Some(accept_th),
            _lock: lock,
        };

        let mut c1 = monio_native_client::Client::connect(&rt, "unix-before").unwrap();
        c1.open_session().unwrap();

        // Inject a transient ECONNABORTED into Unix accept_loop.
        tx.send(Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionAborted,
            "injected transient ECONNABORTED",
        )))
        .unwrap();
        std::thread::sleep(Duration::from_millis(80));

        // Existing client, socket/token files, and new connections MUST all continue working!
        assert!(
            host.socket.exists(),
            "Unix socket must remain after ECONNABORTED"
        );
        assert!(
            host.token_path.exists(),
            "Unix token must remain after ECONNABORTED"
        );
        assert!(c1.targets().is_ok(), "existing client must remain alive");
        let mut c2 = monio_native_client::Client::connect(&rt, "unix-after").unwrap();
        c2.open_session().unwrap();
        assert_eq!(c2.targets().unwrap().len(), 3);

        drop(tx);
        host.shutdown();
        let _ = std::fs::remove_dir_all(&rt);
    }

    #[test]
    fn p1_4_unit_fail_closed_peer_matching_and_issuance_guards() {
        use crate::peer::PeerInfo;
        let owner = PeerInfo::new(Some(100), Some("/bin/a".into()), Some(7));
        let same = PeerInfo::new(Some(100), Some("/bin/a".into()), Some(7));
        let diff_pid = PeerInfo::new(Some(101), Some("/bin/a".into()), Some(7));
        let diff_ver = PeerInfo::new(Some(100), Some("/bin/a".into()), Some(8));
        let missing = PeerInfo::new(None, None, None);

        // Fail closed on any None or mismatched pid / pid_version (double-sample check).
        assert!(single_peer_matches(owner.pid, owner.pid_version, &same));
        assert!(!single_peer_matches(
            owner.pid,
            owner.pid_version,
            &diff_pid
        ));
        assert!(!single_peer_matches(
            owner.pid,
            owner.pid_version,
            &diff_ver
        ));
        assert!(!single_peer_matches(owner.pid, owner.pid_version, &missing));
        assert!(!single_peer_matches(None, None, &same));
        assert!(!single_peer_matches(None, None, &missing));

        let make_sess = |conn_key: Option<&str>, ver: (u32, u32)| Session {
            id: "s".into(),
            generation: AtomicU64::new(1),
            writable: AtomicBool::new(true),
            approved: Mutex::new(HashSet::new()),
            caps: HashSet::new(),
            released: std::sync::atomic::AtomicUsize::new(0),
            ops: Mutex::new(HashMap::new()),
            lease_until: Mutex::new(std::time::Instant::now() + Duration::from_secs(60)),
            hard_until: std::time::Instant::now() + Duration::from_secs(60),
            conn_key: conn_key.map(String::from),
            client_version: ver,
            client_label: String::new(),
            data_streams: Mutex::new(Vec::new()),
        };

        // Version < 0.3 refused with unsupported + versionMismatch + upgrade.
        let e_ver =
            require_data_channel_ready(&make_sess(Some("k"), (0, 2)), &owner, "display.snapshot")
                .unwrap_err();
        assert_eq!(e_ver.code, ErrorCode::Unsupported);
        assert_eq!(e_ver.reason.as_deref(), Some("versionMismatch"));
        assert_eq!(e_ver.next_action.as_deref(), Some("upgrade"));

        // Legacy bearer session (conn_key = None) refused with challengeRequired.
        let e_ch =
            require_data_channel_ready(&make_sess(None, (0, 3)), &owner, "capture.dataChannel")
                .unwrap_err();
        assert_eq!(e_ch.code, ErrorCode::NotAuthorized);
        assert_eq!(e_ch.reason.as_deref(), Some("challengeRequired"));

        // Missing peer PID refused with peerIdentityUnavailable.
        let e_pid = require_data_channel_ready(
            &make_sess(Some("k"), (0, 3)),
            &missing,
            "audio.dataChannel",
        )
        .unwrap_err();
        assert_eq!(e_pid.code, ErrorCode::NotAuthorized);
        assert_eq!(e_pid.reason.as_deref(), Some("peerIdentityUnavailable"));

        assert!(
            require_data_channel_ready(
                &make_sess(Some("k"), (0, 3)),
                &owner,
                "capture.dataChannel"
            )
            .is_ok()
        );

        // Per-session ticket cap (F18): session A capped at MAX_TICKETS_PER_SESSION while B is free.
        let mut tickets = HashMap::new();
        let now = std::time::Instant::now();
        for i in 0..MAX_TICKETS_PER_SESSION {
            check_ticket_quota(&mut tickets, "sess-a", now, "capture.dataChannel").unwrap();
            tickets.insert(
                format!("t-{i}"),
                TicketEntry {
                    session_id: "sess-a".into(),
                    owner_pid: Some(100),
                    owner_pid_version: Some(7),
                    kind: TicketKind::Capture {
                        subscription_id: "sub".into(),
                    },
                    expires_at: now + Duration::from_secs(10),
                },
            );
        }
        let e_cap =
            check_ticket_quota(&mut tickets, "sess-a", now, "capture.dataChannel").unwrap_err();
        assert_eq!(e_cap.code, ErrorCode::ResourceLimit);
        assert!(check_ticket_quota(&mut tickets, "sess-b", now, "capture.dataChannel").is_ok());
    }
}
