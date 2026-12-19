//! Per-session and per-target user approval through an external approver program
//! (DEF-authz-2b / Item 547 Batch 2 P1-2).
//!
//! Session mode (`session.open`): runs `APPROVER <client label> <capability>...` and reads
//! `{"allow":["cap",...]}` from stdout.
//!
//! Target mode (`targets.pick`, `display.pick`, `window.manage`): runs `APPROVER --mode target`
//! with a single JSON request on stdin (`mode`, `nonce`, `targetKey`, `kind`, `clientLabel`,
//! `peerPid`, `peerPath`, `subject`) and accepts ONLY stdout JSON (`<= 4096` bytes) with strict
//! boolean `"allow": true`, constant-time matching `nonce`, and matching `targetKey`.
//!
//! Exit status non-zero, timeout, malformed output, or panic all fail closed (deny).
use crate::peer::PeerInfo;
use crate::server::SessionPolicy;
use monio_native_core::error::{ErrorCode, RpcError};
use monio_native_core::protocol::ct_eq;
#[cfg(unix)]
use monio_native_core::protocol::random_hex;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
#[cfg(unix)]
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const MAX_LABEL: usize = 80;
/// Maximum canonical filesystem path length carried in target-approval prompts (P2-2).
pub const MAX_PATH_BYTES: usize = 1024;
#[cfg(unix)]
const MAX_OUT: u64 = 4096;
/// Max pending consent dialogs (session + target combined) waiting on the shared gate.
pub const MAX_WAITING: usize = 4;
/// Post-close grace period during which synthetic input, focus and overlays stay suspended (F3/A1).
pub const DEFAULT_DIALOG_GRACE: Duration = Duration::from_millis(1500);
/// Default cooldown after a denial or timeout for a given peer key (F7/N6).
pub const DEFAULT_COOLDOWN: Duration = Duration::from_secs(30);
/// Default per-session target prompt rate cap (prompts per minute, F7).
pub const DEFAULT_TARGET_RATE_PER_MIN: usize = 4;
/// Looser per-executable target prompt rate cap (prompts per minute) limiting respawning clients.
pub const DEFAULT_TARGET_EXEC_RATE_PER_MIN: usize = 12;
/// Bounded wait for in-flight suspendable calls to drain once a dialog is armed (P3-1).
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

pub fn sanitize_label(l: &str) -> String {
    let s: String = l
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_LABEL)
        .collect();
    if s.trim().is_empty() {
        "(unnamed client)".into()
    } else {
        s
    }
}

/// Strip control characters from a host-resolved path while preserving the full path up to
/// [`MAX_PATH_BYTES`] characters so long launch/exec paths are never silently truncated (P2-2).
pub fn sanitize_path(p: &str) -> String {
    p.chars()
        .filter(|c| !c.is_control())
        .take(MAX_PATH_BYTES)
        .collect()
}

/// Cooldown key combining kernel-observed executable path and pid/pidversion when available,
/// so separate instances of the same binary (e.g. `monio mcp`) do not collide (N6).
/// Falls back to `pid:pidversion` (or `pid`) if `path` is `None`, and sanitized `label` only
/// when `pid` is `None`.
pub fn peer_cooldown_key(peer: &PeerInfo, label: &str) -> String {
    match (&peer.path, peer.pid, peer.pid_version) {
        (Some(p), Some(pid), Some(ver)) => format!("peer:{p}:{pid}:{ver}"),
        (Some(p), Some(pid), None) => format!("peer:{p}:{pid}"),
        (Some(p), None, _) => format!("peer:{p}"),
        (None, Some(pid), Some(ver)) => format!("pid:{pid}:{ver}"),
        (None, Some(pid), None) => format!("pid:{pid}"),
        (None, None, _) => format!("label:{}", sanitize_label(label)),
    }
}

/// Validate an external approver executable path before startup (F21).
/// On Unix: must be absolute, a regular file (NOT a symlink), owned by the current host
/// user or root, and not writable by group or others (`mode & 0o022 == 0`).
pub fn validate_approver_path(path: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err(format!(
            "approver path must be absolute: {}",
            path.display()
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::symlink_metadata(path)
            .map_err(|e| format!("cannot stat approver {}: {e}", path.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "approver path must not be a symlink: {}",
                path.display()
            ));
        }
        if !meta.file_type().is_file() {
            return Err(format!(
                "approver path must be a regular file: {}",
                path.display()
            ));
        }
        let host_uid = unsafe { libc::geteuid() };
        let file_uid = meta.uid();
        if file_uid != host_uid && file_uid != 0 {
            return Err(format!(
                "approver {} must be owned by host uid ({host_uid}) or root (0), got {file_uid}",
                path.display()
            ));
        }
        let mode = meta.mode() & 0o777;
        if mode & 0o022 != 0 {
            return Err(format!(
                "approver {} must not be writable by group or others (mode {:04o})",
                path.display(),
                mode
            ));
        }
    }
    Ok(())
}

/// Host-resolved subject shown in a dynamic per-target approval prompt (R2.1 §2.2.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetApprovalSubject<'a> {
    Window {
        target_ref: &'a str,
        incarnation: u64,
        app: &'a str,
        title: Option<&'a str>,
    },
    Display {
        display_id: &'a str,
        primary: bool,
        pixel_size: [u32; 2],
        layout_generation: u64,
    },
    ProcessFocus {
        pid: i32,
        exe_path: &'a str,
        app_name: &'a str,
        identity_token: &'a str,
    },
    AppLaunch {
        app_name: &'a str,
        bundle_id: Option<&'a str>,
        resolved_app_path: &'a str,
    },
    AppKill {
        pid: Option<i32>,
        bundle_id: Option<&'a str>,
        exe_path: Option<&'a str>,
        resolved_targets: &'a [String],
        force: bool,
    },
}

impl TargetApprovalSubject<'_> {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Window { .. } => "window",
            Self::Display { .. } => "display",
            Self::ProcessFocus { .. } => "processFocus",
            Self::AppLaunch { .. } => "appLaunch",
            Self::AppKill { .. } => "appKill",
        }
    }

    pub fn target_key(&self) -> String {
        match self {
            Self::Window {
                target_ref,
                incarnation,
                ..
            } => format!("window:{target_ref}:{incarnation}"),
            Self::Display {
                display_id,
                layout_generation,
                pixel_size,
                ..
            } => format!(
                "display:{display_id}:{layout_generation}:{}x{}",
                pixel_size[0], pixel_size[1]
            ),
            Self::ProcessFocus {
                pid,
                identity_token,
                ..
            } => format!("focus:{pid}:{identity_token}"),
            Self::AppLaunch {
                resolved_app_path, ..
            } => format!("launch:{resolved_app_path}"),
            Self::AppKill {
                pid,
                bundle_id,
                exe_path,
                resolved_targets,
                force,
            } => format!(
                "kill:{}:{}:{}:{}:{}",
                pid.map(|p| p.to_string()).unwrap_or_else(|| "none".into()),
                bundle_id.unwrap_or("none"),
                exe_path.unwrap_or("none"),
                resolved_targets.join(","),
                if *force { "force" } else { "term" }
            ),
        }
    }

    pub fn to_json(&self) -> Value {
        match self {
            Self::Window {
                target_ref,
                incarnation,
                app,
                title,
            } => json!({
                "targetRef": target_ref,
                "incarnation": incarnation,
                "app": sanitize_label(app),
                "title": title.map(sanitize_label),
            }),
            Self::Display {
                display_id,
                primary,
                pixel_size,
                layout_generation,
            } => json!({
                "displayId": display_id,
                "primary": primary,
                "pixelSize": { "w": pixel_size[0], "h": pixel_size[1] },
                "layoutGeneration": layout_generation,
            }),
            Self::ProcessFocus {
                pid,
                exe_path,
                app_name,
                identity_token,
            } => json!({
                "pid": pid,
                "exePath": sanitize_path(exe_path),
                "appName": sanitize_label(app_name),
                "identityToken": identity_token,
            }),
            Self::AppLaunch {
                app_name,
                bundle_id,
                resolved_app_path,
            } => json!({
                "appName": sanitize_label(app_name),
                "bundleId": bundle_id.map(sanitize_label),
                "resolvedAppPath": sanitize_path(resolved_app_path),
            }),
            Self::AppKill {
                pid,
                bundle_id,
                exe_path,
                resolved_targets,
                force,
            } => json!({
                "pid": pid,
                "bundleId": bundle_id.map(sanitize_label),
                "exePath": exe_path.map(sanitize_path),
                "resolvedTargets": resolved_targets.iter().map(|t| sanitize_path(t)).collect::<Vec<_>>(),
                "force": force,
            }),
        }
    }
}

/// Request handed to a [`TargetPolicy`] closure.
pub struct TargetApprovalRequest<'a> {
    pub peer: &'a PeerInfo,
    pub session_id: &'a str,
    pub client_label: &'a str,
    pub subject: TargetApprovalSubject<'a>,
}

/// Panic inside the closure is caught and treated as `false` (fail closed).
pub type TargetPolicy = Arc<dyn Fn(&TargetApprovalRequest<'_>) -> bool + Send + Sync>;

#[derive(Default)]
struct DialogGateState {
    active: bool,
    grace_until: Option<Instant>,
    in_flight: usize,
}

/// Shared dialog gate between `SessionPolicy` (`session.open`) and `TargetPolicy`
/// (`targets.pick` / `display.pick` / `window.manage`). Guarantees:
/// - at most one dialog runs host-wide at a time,
/// - at most `MAX_WAITING` dialogs wait in total (overflow refused without cooldown),
/// - agent overlays are hidden immediately when a dialog opens (A1),
/// - suspendable RPCs (`inputinject.send`, `input.act`, `cursor.*`, `annotation.*`,
///   `menu.invoke`, `window.manage`) are refused host-wide while active plus `grace` (F3/A1/N6),
/// - dialog arming serializes ahead of checking in-flight suspendable calls.
pub struct DialogGate {
    serialize: Mutex<()>,
    waiting: AtomicUsize,
    state: Mutex<DialogGateState>,
    cv: Condvar,
    on_open: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    grace: Duration,
}

impl Default for DialogGate {
    fn default() -> Self {
        Self::new()
    }
}

impl DialogGate {
    pub fn new() -> Self {
        Self::with_grace(DEFAULT_DIALOG_GRACE)
    }

    pub fn with_grace(grace: Duration) -> Self {
        Self {
            serialize: Mutex::new(()),
            waiting: AtomicUsize::new(0),
            state: Mutex::new(DialogGateState::default()),
            cv: Condvar::new(),
            on_open: Mutex::new(None),
            grace,
        }
    }

    /// Register a callback invoked (outside internal locks) immediately before any dialog runs.
    pub fn set_on_open(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        *self.on_open.lock().unwrap_or_else(|e| e.into_inner()) = Some(cb);
    }

    /// Whether a consent dialog is currently open or inside its post-close grace period.
    pub fn is_suspended(&self) -> bool {
        let now = Instant::now();
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.active || st.grace_until.is_some_and(|u| now < u)
    }

    /// Enter a suspendable RPC (`inputinject.send`, `input.act`, `cursor.*`, `annotation.*`,
    /// `menu.invoke`, `window.manage`). Refuses immediately with `Busy` + `consentDialogActive`
    /// + `.retryable()` while a dialog is active or inside the grace window (N6).
    pub fn enter_suspendable(&self, stage: &str) -> Result<SuspendableGuard<'_>, RpcError> {
        let now = Instant::now();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.active || st.grace_until.is_some_and(|u| now < u) {
            return Err(consent_dialog_active_error(stage));
        }
        st.in_flight += 1;
        Ok(SuspendableGuard { gate: self })
    }

    /// Acquire the single host-wide dialog slot. Returns [`DialogAcquire::QueueFull`] if
    /// `MAX_WAITING` is reached or [`DialogAcquire::DrainTimeout`] if in-flight suspendable
    /// calls do not drain within `DRAIN_TIMEOUT` (caller MUST NOT start denial cooldown).
    pub fn try_acquire_dialog(&self) -> DialogAcquire<'_> {
        if self.waiting.fetch_add(1, Ordering::SeqCst) >= MAX_WAITING {
            self.waiting.fetch_sub(1, Ordering::SeqCst);
            return DialogAcquire::QueueFull;
        }
        let slot = WaitingSlot { gate: self };
        let _lock = self.serialize.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.active = true;
            let deadline = Instant::now() + DRAIN_TIMEOUT;
            while st.in_flight > 0 {
                let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                    st.active = false;
                    return DialogAcquire::DrainTimeout;
                };
                if rem.is_zero() {
                    st.active = false;
                    return DialogAcquire::DrainTimeout;
                }
                let (next, timeout_res) = self
                    .cv
                    .wait_timeout(st, rem)
                    .unwrap_or_else(|e| e.into_inner());
                st = next;
                if timeout_res.timed_out() && st.in_flight > 0 {
                    st.active = false;
                    return DialogAcquire::DrainTimeout;
                }
            }
        }
        // Hide all overlays host-wide BEFORE invoking the policy / spawning the approver (A1).
        if let Some(cb) = self
            .on_open
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb()));
        }
        DialogAcquire::Acquired(DialogGuard {
            gate: self,
            _lock,
            _slot: slot,
        })
    }
}

/// Outcome of attempting to acquire the shared host-wide [`DialogGate`].
pub enum DialogAcquire<'a> {
    /// Dialog gate armed, in-flight suspendable calls drained, and overlays hidden.
    Acquired(DialogGuard<'a>),
    /// `MAX_WAITING` waiters already queued; caller must refuse without starting cooldown (N6).
    QueueFull,
    /// In-flight suspendable calls did not drain within `DRAIN_TIMEOUT`; fail closed without
    /// opening the dialog over active input/overlays and without starting cooldown (P3-1).
    DrainTimeout,
}

/// Host-side pre-gate flood and cooldown limiter (P2-1).
/// Evaluated STRICTLY BEFORE arming [`DialogGate`], so requests refused by cooldown or rate
/// cap return immediately without queuing, hiding overlays, or arming `consentDialogActive`.
pub struct ApprovalLimiter {
    cooldown: Duration,
    target_session_rate_per_min: usize,
    target_exec_rate_per_min: usize,
    inner: Mutex<ApprovalLimiterState>,
}

#[derive(Default)]
struct ApprovalLimiterState {
    session_denied: HashMap<String, Instant>,
    target_denied: HashMap<String, Instant>,
    target_session_rate: HashMap<String, VecDeque<Instant>>,
    target_exec_rate: HashMap<String, VecDeque<Instant>>,
}

impl Default for ApprovalLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl ApprovalLimiter {
    pub fn new() -> Self {
        Self::with_limits(
            DEFAULT_COOLDOWN,
            DEFAULT_TARGET_RATE_PER_MIN,
            DEFAULT_TARGET_EXEC_RATE_PER_MIN,
        )
    }

    pub fn with_limits(
        cooldown: Duration,
        target_session_rate_per_min: usize,
        target_exec_rate_per_min: usize,
    ) -> Self {
        Self {
            cooldown,
            target_session_rate_per_min,
            target_exec_rate_per_min,
            inner: Mutex::new(ApprovalLimiterState::default()),
        }
    }

    pub fn is_session_cooling_down(&self, peer: &PeerInfo, label: &str) -> bool {
        let key = peer_cooldown_key(peer, label);
        let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        st.session_denied
            .get(&key)
            .is_some_and(|t| t.elapsed() < self.cooldown)
    }

    pub fn record_session_denial(&self, peer: &PeerInfo, label: &str) {
        let key = peer_cooldown_key(peer, label);
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.session_denied.len() > 256 {
            let cd = self.cooldown;
            st.session_denied.retain(|_, t| t.elapsed() < cd);
        }
        st.session_denied.insert(key, Instant::now());
    }

    /// Returns `true` if a target prompt is eligible right now (not in cooldown and within
    /// both the per-session rate cap and the looser per-executable cap for respawning clients).
    /// Records the prompt timestamp in the rate windows; does NOT start denial cooldown.
    pub fn allow_target_prompt(&self, peer: &PeerInfo, session_id: &str, label: &str) -> bool {
        if self.target_session_rate_per_min == 0 || self.target_exec_rate_per_min == 0 {
            return false;
        }
        let key = peer_cooldown_key(peer, label);
        let now = Instant::now();
        let window = Duration::from_secs(60);
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st
            .target_denied
            .get(&key)
            .is_some_and(|t| now.saturating_duration_since(*t) < self.cooldown)
        {
            return false;
        }
        // Check per-session window without mutating if capped.
        if st.target_session_rate.len() > 256 {
            st.target_session_rate.retain(|_, q| {
                while q
                    .front()
                    .is_some_and(|t| now.saturating_duration_since(*t) >= window)
                {
                    q.pop_front();
                }
                !q.is_empty()
            });
        }
        {
            let q = st
                .target_session_rate
                .entry(session_id.to_string())
                .or_default();
            while q
                .front()
                .is_some_and(|t| now.saturating_duration_since(*t) >= window)
            {
                q.pop_front();
            }
            if q.len() >= self.target_session_rate_per_min {
                return false;
            }
        }
        // Looser per-executable cap limits clients that respawn processes to get fresh PID keys.
        let exec_key = peer.path.as_deref();
        if let Some(ek) = exec_key {
            if st.target_exec_rate.len() > 256 {
                st.target_exec_rate.retain(|_, q| {
                    while q
                        .front()
                        .is_some_and(|t| now.saturating_duration_since(*t) >= window)
                    {
                        q.pop_front();
                    }
                    !q.is_empty()
                });
            }
            let eq = st.target_exec_rate.entry(ek.to_string()).or_default();
            while eq
                .front()
                .is_some_and(|t| now.saturating_duration_since(*t) >= window)
            {
                eq.pop_front();
            }
            if eq.len() >= self.target_exec_rate_per_min {
                return false;
            }
            eq.push_back(now);
        }
        st.target_session_rate
            .entry(session_id.to_string())
            .or_default()
            .push_back(now);
        true
    }

    pub fn record_target_denial(&self, peer: &PeerInfo, label: &str) {
        let key = peer_cooldown_key(peer, label);
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.target_denied.len() > 256 {
            let cd = self.cooldown;
            st.target_denied.retain(|_, t| t.elapsed() < cd);
        }
        st.target_denied.insert(key, Instant::now());
    }
}

pub fn consent_dialog_active_error(stage: &str) -> RpcError {
    RpcError::new(
        ErrorCode::Busy,
        stage,
        "consent dialog is active; retry after it closes",
    )
    .reason("consentDialogActive")
    .retryable()
}

pub struct SuspendableGuard<'a> {
    gate: &'a DialogGate,
}

impl Drop for SuspendableGuard<'_> {
    fn drop(&mut self) {
        let mut st = self.gate.state.lock().unwrap_or_else(|e| e.into_inner());
        st.in_flight = st.in_flight.saturating_sub(1);
        if st.in_flight == 0 {
            self.gate.cv.notify_all();
        }
    }
}

struct WaitingSlot<'a> {
    gate: &'a DialogGate,
}

impl Drop for WaitingSlot<'_> {
    fn drop(&mut self) {
        self.gate.waiting.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct DialogGuard<'a> {
    gate: &'a DialogGate,
    _lock: std::sync::MutexGuard<'a, ()>,
    _slot: WaitingSlot<'a>,
}

impl Drop for DialogGuard<'_> {
    fn drop(&mut self) {
        let mut st = self.gate.state.lock().unwrap_or_else(|e| e.into_inner());
        st.active = false;
        st.grace_until = Some(Instant::now() + self.gate.grace);
    }
}

/// Build a `SessionPolicy` that asks `approver`. Prompts are serialized by the host's
/// shared [`DialogGate`] when used via `monio_native_host::start*`.
pub fn command_policy(approver: PathBuf, timeout: Duration) -> SessionPolicy {
    command_policy_with(approver, timeout, DEFAULT_COOLDOWN)
}

/// Like `command_policy`, with the cooldown after a denial or timeout keyed by
/// [`peer_cooldown_key`] (N6).
pub fn command_policy_with(
    approver: PathBuf,
    timeout: Duration,
    cooldown: Duration,
) -> SessionPolicy {
    let denied_at: Arc<Mutex<HashMap<String, Instant>>> = Arc::new(Mutex::new(HashMap::new()));
    let absolute = approver.is_absolute();
    Arc::new(
        move |peer: &PeerInfo, label: &str, requested: &[String]| -> Vec<String> {
            if !absolute {
                return vec![];
            }
            let key = peer_cooldown_key(peer, label);
            if let Some(t) = denied_at
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&key)
                && t.elapsed() < cooldown
            {
                return vec![];
            }
            let result = run_once(&approver, &sanitize_label(label), peer, requested, timeout);
            if result.is_empty() {
                let mut d = denied_at.lock().unwrap_or_else(|e| e.into_inner());
                if d.len() > 256 {
                    d.retain(|_, t| t.elapsed() < cooldown);
                }
                d.insert(key, Instant::now());
            }
            result
        },
    )
}

/// Build a `TargetPolicy` that invokes `approver --mode target` with JSON on stdin
/// and enforces the strict JSON boolean reply contract (F8), peer-level denial cooldown
/// (F7/N6), and per-session rate cap (F7).
pub fn target_command_policy(approver: PathBuf, timeout: Duration) -> TargetPolicy {
    target_command_policy_with(
        approver,
        timeout,
        DEFAULT_COOLDOWN,
        DEFAULT_TARGET_RATE_PER_MIN,
    )
}

/// Like [`target_command_policy`], with explicit cooldown and per-session rate cap.
pub fn target_command_policy_with(
    approver: PathBuf,
    timeout: Duration,
    cooldown: Duration,
    rate_per_min: usize,
) -> TargetPolicy {
    let denied_at: Arc<Mutex<HashMap<String, Instant>>> = Arc::new(Mutex::new(HashMap::new()));
    let rate_log: Arc<Mutex<HashMap<String, VecDeque<Instant>>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let absolute = approver.is_absolute();
    Arc::new(move |req: &TargetApprovalRequest<'_>| -> bool {
        if !absolute || rate_per_min == 0 {
            return false;
        }
        let key = peer_cooldown_key(req.peer, req.client_label);
        if let Some(t) = denied_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            && t.elapsed() < cooldown
        {
            return false;
        }
        // Per-session rate cap: excess requests are refused immediately WITHOUT starting denial cooldown.
        {
            let now = Instant::now();
            let window = Duration::from_secs(60);
            let mut rl = rate_log.lock().unwrap_or_else(|e| e.into_inner());
            if rl.len() > 256 {
                rl.retain(|_, q| {
                    while q
                        .front()
                        .is_some_and(|t| now.saturating_duration_since(*t) >= window)
                    {
                        q.pop_front();
                    }
                    !q.is_empty()
                });
            }
            let q = rl.entry(req.session_id.to_string()).or_default();
            while q
                .front()
                .is_some_and(|t| now.saturating_duration_since(*t) >= window)
            {
                q.pop_front();
            }
            if q.len() >= rate_per_min {
                return false;
            }
            q.push_back(now);
        }
        let allow = run_target_once(&approver, req, timeout);
        if !allow {
            let mut d = denied_at.lock().unwrap_or_else(|e| e.into_inner());
            if d.len() > 256 {
                d.retain(|_, t| t.elapsed() < cooldown);
            }
            d.insert(key, Instant::now());
        }
        allow
    })
}

/// Strictly parse a target-approval reply: requires JSON object with boolean `"allow": true`,
/// constant-time matching `nonce`, and exact matching `targetKey` (F8).
pub fn parse_target_reply(text: &str, expected_nonce: &str, expected_target_key: &str) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(text.trim()) else {
        return false;
    };
    let Some(obj) = v.as_object() else {
        return false;
    };
    if obj.get("allow").and_then(Value::as_bool) != Some(true) {
        return false;
    }
    let Some(nonce) = obj.get("nonce").and_then(Value::as_str) else {
        return false;
    };
    if !ct_eq(nonce, expected_nonce) {
        return false;
    }
    let Some(target_key) = obj.get("targetKey").and_then(Value::as_str) else {
        return false;
    };
    target_key == expected_target_key
}

fn run_once(
    approver: &Path,
    label: &str,
    peer: &PeerInfo,
    requested: &[String],
    timeout: Duration,
) -> Vec<String> {
    #[cfg(unix)]
    {
        let Ok(mut child) = Command::new(approver)
            .arg(label)
            .args(requested)
            .env(
                "MONIO_PEER_PID",
                peer.pid.map(|p| p.to_string()).unwrap_or_default(),
            )
            .env("MONIO_PEER_PATH", peer.path.clone().unwrap_or_default())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .process_group(0) // own group: a timeout kills the approver AND anything it spawned
            .spawn()
        else {
            return vec![];
        };
        let out = child.stdout.take();
        let reader = std::thread::spawn(move || {
            let mut s = String::new();
            if let Some(o) = out {
                let _ = o.take(MAX_OUT).read_to_string(&mut s);
            }
            s
        });
        let end = Instant::now() + timeout;
        let ok = loop {
            match child.try_wait() {
                Ok(Some(st)) => break st.success(),
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(30)),
                _ => {
                    // SIGKILL the whole group; a grandchild holding the stdout pipe must not outlive the timeout.
                    unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
                    let _ = child.kill();
                    let _ = child.wait();
                    break false;
                }
            }
        };
        if !ok {
            return vec![]; // do not wait for the reader: nothing it read can be trusted
        }
        // Exit 0 but a descendant may still hold stdout: kill the group so the reader cannot block the gate.
        unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
        let text = reader.join().unwrap_or_default();
        serde_json::from_str::<Value>(text.trim())
            .ok()
            .and_then(|v| v.get("allow").and_then(|a| a.as_array().cloned()))
            .map(|a| {
                a.iter()
                    .filter_map(|c| c.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default()
    }
    #[cfg(not(unix))]
    {
        let _ = (approver, label, peer, requested, timeout);
        vec![]
    }
}

#[cfg(unix)]
fn write_stdin_nosigpipe(stdin: &mut std::process::ChildStdin, data: &[u8]) {
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        const F_SETNOSIGPIPE: libc::c_int = 73;
        unsafe {
            let _ = libc::fcntl(stdin.as_raw_fd(), F_SETNOSIGPIPE, 1);
        }
        let _ = stdin.write_all(data);
    }
    #[cfg(not(target_os = "macos"))]
    {
        // Block SIGPIPE on the calling thread only so embedding apps with default SIGPIPE
        // disposition are never killed if the approver exits before reading stdin (P3-10).
        unsafe {
            let mut set: libc::sigset_t = std::mem::zeroed();
            let mut old: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigaddset(&mut set, libc::SIGPIPE);
            let masked = libc::pthread_sigmask(libc::SIG_BLOCK, &set, &mut old) == 0;
            let res = stdin.write_all(data);
            if res.is_err() && masked {
                let mut pending: libc::sigset_t = std::mem::zeroed();
                if libc::sigpending(&mut pending) == 0
                    && libc::sigismember(&pending, libc::SIGPIPE) == 1
                {
                    let ts = libc::timespec {
                        tv_sec: 0,
                        tv_nsec: 0,
                    };
                    let _ = libc::sigtimedwait(&set, std::ptr::null_mut(), &ts);
                }
            }
            if masked {
                let _ = libc::pthread_sigmask(libc::SIG_SETMASK, &old, std::ptr::null_mut());
            }
        }
    }
}

fn run_target_once(approver: &Path, req: &TargetApprovalRequest<'_>, timeout: Duration) -> bool {
    #[cfg(unix)]
    {
        let nonce = random_hex(16);
        let target_key = req.subject.target_key();
        let payload = json!({
            "mode": "target",
            "nonce": nonce,
            "targetKey": target_key,
            "kind": req.subject.kind(),
            "clientLabel": sanitize_label(req.client_label),
            "peerPid": req.peer.pid,
            "peerPath": req.peer.path,
            "subject": req.subject.to_json(),
        });
        let Ok(mut payload_bytes) = serde_json::to_vec(&payload) else {
            return false;
        };
        payload_bytes.push(b'\n');

        let Ok(mut child) = Command::new(approver)
            .args(["--mode", "target"])
            .env(
                "MONIO_PEER_PID",
                req.peer.pid.map(|p| p.to_string()).unwrap_or_default(),
            )
            .env("MONIO_PEER_PATH", req.peer.path.clone().unwrap_or_default())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .process_group(0)
            .spawn()
        else {
            return false;
        };
        if let Some(mut stdin) = child.stdin.take() {
            write_stdin_nosigpipe(&mut stdin, &payload_bytes);
            drop(stdin); // EOF immediately
        }
        let out = child.stdout.take();
        let reader = std::thread::spawn(move || {
            let mut s = String::new();
            if let Some(o) = out {
                let _ = o.take(MAX_OUT).read_to_string(&mut s);
            }
            s
        });
        let end = Instant::now() + timeout;
        let ok = loop {
            match child.try_wait() {
                Ok(Some(st)) => break st.success(),
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(30)),
                _ => {
                    unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
                    let _ = child.kill();
                    let _ = child.wait();
                    break false;
                }
            }
        };
        if !ok {
            return false;
        }
        unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
        let text = reader.join().unwrap_or_default();
        parse_target_reply(&text, &nonce, &target_key)
    }
    #[cfg(not(unix))]
    {
        let _ = (approver, req, timeout);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_target_reply_requires_strict_bool_nonce_and_target_key() {
        assert!(parse_target_reply(
            r#"{"allow":true,"nonce":"abc","targetKey":"window:w1:1"}"#,
            "abc",
            "window:w1:1"
        ));
        // Old approver outputting an array must fail closed (F8).
        assert!(!parse_target_reply(
            r#"{"allow":["target"],"nonce":"abc","targetKey":"window:w1:1"}"#,
            "abc",
            "window:w1:1"
        ));
        // String "true" / integer 1 must fail closed.
        assert!(!parse_target_reply(
            r#"{"allow":"true","nonce":"abc","targetKey":"window:w1:1"}"#,
            "abc",
            "window:w1:1"
        ));
        assert!(!parse_target_reply(
            r#"{"allow":1,"nonce":"abc","targetKey":"window:w1:1"}"#,
            "abc",
            "window:w1:1"
        ));
        // False / wrong nonce / wrong targetKey / missing fields.
        assert!(!parse_target_reply(
            r#"{"allow":false,"nonce":"abc","targetKey":"window:w1:1"}"#,
            "abc",
            "window:w1:1"
        ));
        assert!(!parse_target_reply(
            r#"{"allow":true,"nonce":"abd","targetKey":"window:w1:1"}"#,
            "abc",
            "window:w1:1"
        ));
        assert!(!parse_target_reply(
            r#"{"allow":true,"nonce":"abc","targetKey":"window:w2:1"}"#,
            "abc",
            "window:w1:1"
        ));
        assert!(!parse_target_reply(
            r#"{"allow":true,"nonce":"abc"}"#,
            "abc",
            "window:w1:1"
        ));
    }

    #[test]
    fn peer_cooldown_key_distinguishes_instances_sharing_path() {
        let p1 = PeerInfo::new(Some(100), Some("/usr/local/bin/monio".into()), Some(1));
        let p2 = PeerInfo::new(Some(101), Some("/usr/local/bin/monio".into()), Some(1));
        let p3 = PeerInfo::new(Some(100), Some("/usr/local/bin/monio".into()), Some(2));
        assert_ne!(peer_cooldown_key(&p1, "a"), peer_cooldown_key(&p2, "a"));
        assert_ne!(peer_cooldown_key(&p1, "a"), peer_cooldown_key(&p3, "a"));
        let no_path = PeerInfo::new(Some(200), None, Some(7));
        assert_eq!(peer_cooldown_key(&no_path, "evil"), "pid:200:7");
        let unknown = PeerInfo::new(None, None, None);
        assert_eq!(peer_cooldown_key(&unknown, "my client"), "label:my client");
    }

    #[cfg(unix)]
    #[test]
    fn validate_approver_path_rejects_relative_symlink_and_writable() {
        use std::os::unix::fs::PermissionsExt;
        assert!(validate_approver_path(Path::new("relative/approver")).is_err());

        let base = std::env::temp_dir().join(format!("monio-appr-val-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();

        let good = base.join("good");
        std::fs::write(&good, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&good, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(validate_approver_path(&good).is_ok());

        let group_w = base.join("group_w");
        std::fs::write(&group_w, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&group_w, std::fs::Permissions::from_mode(0o775)).unwrap();
        assert!(validate_approver_path(&group_w).is_err());

        let world_w = base.join("world_w");
        std::fs::write(&world_w, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&world_w, std::fs::Permissions::from_mode(0o757)).unwrap();
        assert!(validate_approver_path(&world_w).is_err());

        let sym = base.join("sym");
        std::os::unix::fs::symlink(&good, &sym).unwrap();
        assert!(validate_approver_path(&sym).is_err());

        let _ = std::fs::remove_dir_all(&base);
    }
}
