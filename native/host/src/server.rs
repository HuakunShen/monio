use monio_native_core::capture::{Hub, Provider};
use monio_native_core::error::{ErrorCode, RpcError};
use monio_native_core::permissions::{PermissionProbe, SyntheticProbe};
use monio_native_core::protocol::*;
use monio_native_core::wire::{self, MAX_FRAME};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAX_CONNECTIONS: usize = 32;
const MAX_SUBS: usize = 8;
const MAX_ID_LEN: usize = 64;
const MAX_OPS: usize = 256;
const MAX_TICKETS: usize = 64;
const MAX_DATA_PER_SESSION: usize = 4;
/// Hard cap for one raw data-channel frame; a larger one is dropped (the reader gets an error header).
const MAX_DATA_FRAME: usize = 64 * 1024 * 1024;
const STALE_AFTER_MS: u64 = 2000;
const MAX_SOCKET_PATH: usize = 100; // sun_path is ~104 bytes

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
}

/// State of a capability group in this running host, derived from the group registry (`capabilities.toml`):
/// `available` only when this host implements the group, its cargo feature (if any) is on AND its provider exists;
/// `backendUnavailable` when compiled in but no provider was configured; otherwise `notCompiledIn`. Anything not
/// `available` is refused at `session.open` even when the operator passed `--grant` or a policy would allow it
/// (a cut build must not advertise or grant what it lacks). `ui-act` is the SIMULATED fixture action only.
fn group_state(sh: &Shared, id: &str) -> &'static str {
    let _ = sh;
    match id {
        "core" | "screen" | "ui-act" => "available",
        "audio-system" if cfg!(feature = "audio") => "available",
        #[cfg(feature = "window")]
        "window" => {
            if sh.desktop.windows.is_some() {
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
        _ => "notCompiledIn",
    }
}

/// Why a capability cannot be granted by this build (None: the build can grant it).
fn missing_reason(sh: &Shared, capability: &str) -> Option<&'static str> {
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
                v["detail"] = json!("window.list only; window.manage is not built yet");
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
    _lock: std::fs::File, // exclusive flock held for the host's lifetime
}
impl RunningHost {
    /// Host-side hard stop of one session; does not wait for the client or any blocked read.
    pub fn stop_session(&self, id: &str) -> bool {
        let s = self.shared.sessions.lock().unwrap().get(id).cloned();
        s.map(|s| stop_now(&self.shared, &s)).is_some()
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
        self.stop.store(true, Ordering::SeqCst);
        let _ = UnixStream::connect(&self.socket); // unblock accept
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
    /// Attached data connections; closed when the session stops.
    data_streams: Mutex<Vec<(u64, UnixStream)>>,
}

struct Shared {
    streams: Mutex<HashMap<u64, UnixStream>>,
    next_conn: AtomicU64,
    hub: Arc<Hub>,
    token: String,
    approve: Approve,
    host_caps: Vec<String>,
    preauth: Duration,
    /// Pre-auth deadlines watched by ONE thread: (deadline, stream, authed flag).
    deadlines: Mutex<Vec<(std::time::Instant, UnixStream, Arc<AtomicBool>)>>,
    lease: Duration,
    policy: Option<SessionPolicy>,
    require_challenge: bool,
    peer_requirement: Option<String>,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    /// One-time data-channel tickets: ticket -> (session id, subscription id, expiry).
    tickets: Mutex<HashMap<String, (String, String, std::time::Instant)>>,
    probe: Box<dyn PermissionProbe>,
    conns: AtomicU64,
    counters: Mutex<HashMap<(String, String), u64>>, // simulated fixture state
    #[cfg_attr(
        not(any(
            feature = "window",
            feature = "ui-tree",
            feature = "input-control",
            feature = "display"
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
}

fn secure_dir(p: &Path) -> std::io::Result<()> {
    if !p.exists() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(p)?;
    }
    let md = std::fs::symlink_metadata(p)?;
    if md.file_type().is_symlink() || !md.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "runtime dir is not a plain directory",
        ));
    }
    if unsafe { libc::geteuid() } != std::os::unix::fs::MetadataExt::uid(&md) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "runtime dir owned by another user",
        ));
    }
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700))
}

pub fn start(cfg: HostConfig, provider: Arc<dyn Provider>) -> std::io::Result<RunningHost> {
    start_with(cfg, provider, DesktopBackends::default())
}

/// `start` plus desktop-control providers (groups `window`, ...). Groups without a provider are `backendUnavailable`.
pub fn start_with(
    cfg: HostConfig,
    provider: Arc<dyn Provider>,
    desktop: DesktopBackends,
) -> std::io::Result<RunningHost> {
    secure_dir(&cfg.runtime_dir)?;
    let socket = cfg.runtime_dir.join("host.sock");
    if socket.as_os_str().len() > MAX_SOCKET_PATH {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "socket path too long",
        ));
    }
    // Exclusive lifetime lock: only the holder may reclaim, bind, or unlink.
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(cfg.runtime_dir.join("host.lock"))?;
    {
        use std::os::fd::AsRawFd;
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AddrInUse,
                "a host is already running here",
            ));
        }
    }
    if socket.exists() {
        // We hold the lock, so any leftover socket is dead by construction.
        std::fs::remove_file(&socket)?;
    }
    if cfg.token.as_ref().is_some_and(|t| t.len() < 32) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "token must be at least 32 bytes",
        ));
    }
    let token = cfg.token.clone().unwrap_or_else(|| random_hex(32));
    let write_token_file = cfg.token.is_none();
    let token_path = cfg.runtime_dir.join("host.token");
    let listener = UnixListener::bind(&socket)?;
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
    if write_token_file {
        // Publish the token only after a successful bind, atomically.
        use std::io::Write;
        let tmp = cfg.runtime_dir.join("host.token.tmp");
        let _ = std::fs::remove_file(&tmp);
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(token.as_bytes())?;
        std::fs::rename(&tmp, &token_path)?;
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
    let shared = Arc::new(Shared {
        streams: Mutex::new(HashMap::new()),
        next_conn: AtomicU64::new(1),
        hub: hub.clone(),
        token,
        approve: cfg.approve,
        host_caps: cfg.granted_capabilities.clone(),
        policy: cfg.session_policy,
        deadlines: Mutex::new(Vec::new()),
        tickets: Mutex::new(HashMap::new()),
        require_challenge: cfg.require_challenge,
        peer_requirement: cfg.peer_requirement,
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
    });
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
    let thread = std::thread::spawn(move || {
        for conn in listener.incoming() {
            if stop2.load(Ordering::SeqCst) {
                break;
            }
            let Ok(c) = conn else {
                std::thread::sleep(Duration::from_millis(10)); // e.g. EMFILE: do not spin
                continue;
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

fn peer_uid(s: &UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    #[cfg(target_os = "macos")]
    unsafe {
        let (mut u, mut g) = (0, 0);
        (libc::getpeereid(s.as_raw_fd(), &mut u, &mut g) == 0).then_some(u)
    }
    #[cfg(target_os = "linux")]
    unsafe {
        let mut c: libc::ucred = std::mem::zeroed();
        let mut l = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        (libc::getsockopt(
            s.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut c as *mut _ as *mut _,
            &mut l,
        ) == 0)
            .then_some(c.uid)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = s;
        None
    }
}

fn reply(c: &mut UnixStream, id: &Value, r: Result<Value, RpcError>) -> bool {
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

struct Req {
    id: Value,
    method: String,
    params: Value,
}

fn handle(sh: &Arc<Shared>, mut c: UnixStream) {
    if peer_uid(&c) != Some(unsafe { libc::geteuid() }) {
        return;
    }
    if !crate::peer::peer_allowed(&c, sh.peer_requirement.as_deref()) {
        return; // not the signed embedder we were told to serve
    }
    let peer_info = crate::peer::peer_info(&c);
    let _ = c.set_write_timeout(Some(Duration::from_secs(5))); // a non-reader cannot pin us
    let slot: Arc<Mutex<Option<Arc<Session>>>> = Arc::new(Mutex::new(None));
    let authed_flag = Arc::new(AtomicBool::new(false));
    if let Ok(c2) = c.try_clone() {
        // Total (not per-read) deadline for hello, so a byte-per-9s client cannot hold a slot.
        // One watcher thread serves every connection (no thread per connection).
        sh.deadlines.lock().unwrap().push((
            std::time::Instant::now() + sh.preauth,
            c2,
            authed_flag.clone(),
        ));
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
                    serve_data(&sh, &mut rc, &id, &params, &flag);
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
    let mut session: Option<Arc<Session>> = None;
    while let Ok(req) = rx.recv() {
        if let Some(s) = &session {
            // Lease: expired sessions are stopped (same path as EOF); live calls renew it.
            let now = std::time::Instant::now();
            let mut l = s.lease_until.lock().unwrap();
            if now > *l && s.writable.load(Ordering::SeqCst) {
                drop(l);
                stop_now(sh, s);
            } else if req.method != "host.hello" && req.method != "host.health" {
                *l = (now + sh.lease).min(s.hard_until);
            }
        }
        let res = if !authed && req.method != "host.hello" && req.method != "host.challenge" {
            Err(RpcError::new(
                ErrorCode::NotAuthorized,
                "auth",
                "hello required first",
            ))
        } else if let Some(e) = stale_host_ref(sh, &req.method, &req.params) {
            // An id (or pinned hostId) of an earlier host process: refused, never silently re-bound.
            Err(e)
        } else {
            #[cfg(feature = "trajectory")]
            let r = traj_dispatch(
                sh,
                &peer_info,
                &req.method,
                req.params,
                &mut authed,
                &mut session,
                &mut challenge,
                &mut client_ver,
            );
            #[cfg(not(feature = "trajectory"))]
            let r = dispatch(
                sh,
                &peer_info,
                &req.method,
                req.params,
                &mut authed,
                &mut session,
                &mut challenge,
                &mut client_ver,
            );
            r
        };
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

/// Data connection: a JSON header frame, then exactly `len` raw bytes, per request. Pull model, so a slow
/// reader never queues frames (the hub already keeps only the latest) and never touches the control channel.
fn serve_data(sh: &Arc<Shared>, c: &mut UnixStream, id: &Value, p: &Value, authed: &AtomicBool) {
    let fail = |c: &mut UnixStream, e: RpcError| {
        let _ = wire::write_frame(
            c,
            &serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id,"error":e.to_json()})).unwrap(),
        );
    };
    let bad = || RpcError::new(ErrorCode::NotAuthorized, "data.attach", "bad ticket");
    let Some(ticket) = p.get("ticket").and_then(Value::as_str) else {
        return fail(c, bad());
    };
    // A ticket an earlier host process minted: say so (typed), never a generic "bad ticket".
    if let Some(e) = stale_host_ref(sh, "data.attach", p) {
        return fail(c, e);
    }
    // Single use: removed whether or not it turns out valid.
    let entry = sh.tickets.lock().unwrap().remove(ticket);
    let Some((sid, sub_id, exp)) = entry.filter(|e| e.2 > std::time::Instant::now()) else {
        return fail(c, bad());
    };
    let Some(s) = sh.sessions.lock().unwrap().get(&sid).cloned() else {
        return fail(c, bad());
    };
    let sub = sh.hub.subscription(&sub_id);
    #[cfg(feature = "audio")]
    let asub = sh.hub.audio.get(&sub_id);
    #[cfg(feature = "audio")]
    let unbound = sub.is_none() && asub.is_none();
    #[cfg(not(feature = "audio"))]
    let unbound = sub.is_none();
    if unbound {
        return fail(c, bad());
    }
    let _ = exp;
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
    if !wire::write_frame(
        c,
        &serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id,"result":{"ok":true}})).unwrap(),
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
        // Keep the control session's lease alive while it is being read through the data channel.
        {
            let mut l = s.lease_until.lock().unwrap();
            *l = (std::time::Instant::now() + sh.lease).min(s.hard_until);
        }
        #[cfg(feature = "audio")]
        {
            if req.get("method").and_then(Value::as_str) == Some("data.readAudio") {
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
fn param<'a>(p: &'a Value, k: &str) -> Result<&'a str, RpcError> {
    p.get(k).and_then(Value::as_str).ok_or_else(|| {
        RpcError::new(
            ErrorCode::BadRequest,
            "params",
            format!("missing string `{k}`"),
        )
    })
}
fn ct_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |x, (p, q)| x | (p ^ q)) == 0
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
) -> Result<Value, RpcError> {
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
            let h: Hello = serde_json::from_value(p)
                .map_err(|e| RpcError::new(ErrorCode::BadRequest, "hello", e.to_string()))?;
            let mut host_proof = None;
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
            let (name, sim) = sh.hub.provider_name();
            Ok(serde_json::to_value(HelloResult {
                major: PROTOCOL_MAJOR,
                minor: PROTOCOL_MINOR.min(h.minor),
                host_epoch: sh.hub.host_epoch.clone(),
                host_proof,
                features: {
                    #[allow(unused_mut)] // audio feature may push a second entry
                    let mut f = vec![format!(
                        "capture.{name}{}",
                        if sim { ".simulated" } else { "" }
                    )];
                    #[cfg(feature = "audio")]
                    if sh.hub.provider_supports_audio() {
                        f.push(format!(
                            "audio.system{}",
                            if sim { ".simulated" } else { "" }
                        ));
                    }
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
            // Additive: why each denied capability was denied (notCompiledIn, backendUnavailable, notGranted, policy).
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
            if let Some(pol) = sh.policy.as_ref().filter(|_| !granted.is_empty()) {
                let label = p.get("client").and_then(Value::as_str).unwrap_or("unknown");
                let label: String = label.chars().filter(|c| !c.is_control()).take(64).collect();
                let asked = granted.clone();
                let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    pol(peer_info, &label, &asked)
                }))
                .unwrap_or_default();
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
            let cap = param(&p, "capability")?;
            let st = sh
                .hub
                .provider_permission(cap)
                .unwrap_or_else(|| sh.probe.check(cap));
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
                })
                .collect();
            Ok(json!({"targets": v}))
        }
        "targets.pick" => {
            let s = need_session(session)?;
            require(&s, "target.select", "targets.pick")?;
            let r = TargetRef(param(&p, "target")?.into());
            let d = sh.hub.resolve(&s.id, &r)?;
            let ok = match &sh.approve {
                Approve::All => true,
                Approve::None => false,
                Approve::Apps(a) => a.contains(&d.app),
            };
            if !ok {
                return Err(RpcError::new(
                    ErrorCode::ConsentNeeded,
                    "targets.pick",
                    "user has not approved this target",
                )
                .next("showHostConsent"));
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
            t.retain(|_, v| v.2 > now);
            if t.len() >= MAX_TICKETS {
                return Err(RpcError::new(
                    ErrorCode::ResourceLimit,
                    "capture.dataChannel",
                    "too many outstanding tickets",
                ));
            }
            let ticket = format!("{}.{}", sh.hub.host_epoch, random_hex(24));
            t.insert(
                ticket.clone(),
                (s.id.clone(), sid.to_string(), now + Duration::from_secs(10)),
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
            t.retain(|_, v| v.2 > now);
            if t.len() >= MAX_TICKETS {
                return Err(RpcError::new(
                    ErrorCode::ResourceLimit,
                    #[cfg(feature = "audio")]
                    "audio.dataChannel",
                    "too many outstanding tickets",
                ));
            }
            let ticket = format!("{}.{}", sh.hub.host_epoch, random_hex(24));
            t.insert(
                ticket.clone(),
                (s.id.clone(), sid.to_string(), now + Duration::from_secs(10)),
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
                    if ok {
                        o["title"] = json!(w.title);
                    }
                    o
                })
                .collect();
            Ok(json!({"windows": v, "provider": wp.name(), "simulated": wp.is_simulated()}))
        }
        #[cfg(feature = "display")]
        "display.list" | "display.pick" | "display.capture" => {
            display_call(sh, session, method, &p)
        }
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
                    json!({"elementToken": format!("{sid}:{i}"), "index": i, "parent": par[i], "depth": e.depth,
                        "role": e.role, "label": e.label, "value": e.value,
                        "frame": {"x": e.frame[0], "y": e.frame[1], "w": e.frame[2], "h": e.frame[3]},
                        "actionable": e.actionable, "secure": e.secure})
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
            Ok(
                json!({"elementToken": tok, "index": i, "target": r.0, "depth": e.depth, "role": e.role,
                "label": e.label, "value": e.value,
                "frame": {"x": e.frame[0], "y": e.frame[1], "w": e.frame[2], "h": e.frame[3]},
                "actionable": e.actionable}),
            )
        }
        #[cfg(feature = "input-control")]
        "input.act" => input_act(sh, session, &p),
        // The ONLY path that starts a recording (test record_one_call_site.rs).
        #[cfg(feature = "record")]
        "record.start" => {
            let s = need_session(session)?;
            let resolve = |t: &str| -> Result<String, RpcError> {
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
                Ok(sh.hub.resolve(&s.id, &r)?.id)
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
            let resolve = |t: &str| inject_target(sh, &s, t);
            sh.hook.send_inject(&hook_caller(&s), &p, &resolve)
        }
        #[cfg(feature = "input-inject")]
        "inputinject.state" => {
            let s = need_session(session)?;
            sh.hook.inject_state(&hook_caller(&s))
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
#[cfg(feature = "display")]
fn display_call(
    sh: &Arc<Shared>,
    session: &Option<Arc<Session>>,
    method: &str,
    p: &Value,
) -> Result<Value, RpcError> {
    let s = need_session(session)?;
    require(&s, crate::display::NEEDS, method)?;
    let stopped = || RpcError::new(ErrorCode::Stopped, method, "session stopped");
    if !s.writable.load(Ordering::SeqCst) {
        return Err(stopped());
    }
    let r = sh.display.call(method, &s.id, &sh.approve, p);
    // Stop wins: an image taken while the session was being stopped is dropped, never delivered.
    if !s.writable.load(Ordering::SeqCst) {
        return Err(stopped());
    }
    r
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
) -> Result<Value, RpcError> {
    let watched = session
        .clone()
        .filter(|_| sh.traj.watching() && crate::trajectory::observed(method));
    let Some(s) = watched else {
        return dispatch(
            sh, peer_info, method, p, authed, session, challenge, client_ver,
        );
    };
    sh.traj.gate(&s.id, method)?;
    let params = p.clone();
    let res = dispatch(
        sh, peer_info, method, p, authed, session, challenge, client_ver,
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
                    secure: r.element.secure,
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

/// `input.act`: one background action in ONE window approved for this session. Order of checks: capability, stop,
/// op, element token (stale/unknown) or target, window approval, live window, secure field, parameters, provider.
/// The provider refuses (never prompts) without Accessibility; `allowForeground` is honoured only together with the
/// capability `input.control.foreground`.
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
        return Err(bad("op must be click|drag|scroll|type|key|set_value"));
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
    if element.as_ref().is_some_and(|e| e.element.secure)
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
    };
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
    // Last checks before dispatch: stop wins, and the window must still be the approved one.
    if !s.writable.load(Ordering::SeqCst) {
        return Err(stopped());
    }
    sh.hub.resolve(&s.id, &target)?;
    let del = ip.act(&a)?;
    Ok(
        json!({"op": op, "target": target.0, "elementToken": p.get("elementToken"),
        "delivery": {"mode": del.mode, "effect": del.effect},
        "provider": ip.name(), "simulated": ip.is_simulated()}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn oversize_reply_becomes_resource_limit_not_a_dropped_connection() {
        let (mut a, mut b) = UnixStream::pair().unwrap();
        let big = json!({"x": "y".repeat(MAX_FRAME)});
        assert!(reply(&mut a, &json!("1"), Ok(big)));
        let raw = wire::read_frame(&mut b).unwrap().unwrap();
        let v: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(v["error"]["data"]["code"], "resourceLimit");
        assert_eq!(v["id"], "1");
    }
}
