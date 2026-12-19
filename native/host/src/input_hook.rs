//! Groups `input-hook` and `input-inject` in the host (PARITY G14): authority, lifecycle and limits of monio's global
//! input hook, grab and injection. Core (`monio_native_core::inputhook`) has the policy, redaction and providers; this
//! module decides WHO may start a hook or inject, and makes sure no hook outlives its owner.
//!
//! Rules enforced here (each has a test in `host/tests/inputhook_*.rs`; SIMULATED providers):
//! - Default off: only the `inputhook.start` RPC installs a hook (`InputHookProvider::install_hook` has exactly one
//!   call site, `InputHookHost::start_hook`, whose only caller is the `"inputhook.start"` dispatch arm); only
//!   `inputinject.send` injects (`InputInjectProvider::inject` has one call site, `InputHookHost::send_inject`).
//! - Both groups need the host-owner policy (`--input-hook-policy`), else `policyMissing`. The hook also needs an
//!   indicator (`indicatorMissing`); a failing indicator ends the hook (`indicatorFailed`, fail closed).
//! - One hook per host. It ends on: `inputhook.stop`, the escape chord, session stop/close, lease expiry, client
//!   disconnect (all three via `session_ended`), host exit (SIGTERM path), the duration ceiling (`limitReached`), and
//!   the heartbeat watchdog (`heartbeatLost`: no `inputhook.poll`/`state` from the owner within the policy period).
//!   A `kill -9` cannot run any of this: the OS removes the process's event tap with the process (REAL path NOT
//!   VERIFIED; the SIMULATED test only shows the process is gone and a new host starts clean).
//! - Escape chord events are never delivered and never blocked; while the chord is held, injection is refused.
//! - Key events are suppressed while secure input is active (`secureInputActive`); a grab never blocks them then.
//! - Events stay in a bounded in-memory ring and go only to the owning session (`inputhook.poll`). Nothing is
//!   written to disk; trajectory and record do not see them.
// A single-group build (only `input-hook` or only `input-inject`) compiles the shared host type with the other
// group's paths unreachable (their dispatch arms are absent); allowed instead of a cfg per method.
#![cfg_attr(
    not(all(feature = "input-hook", feature = "input-inject")),
    allow(dead_code)
)]
use monio_native_core::error::{ErrorCode, RpcError};
use monio_native_core::inputhook::*;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::Duration;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum HookIndicatorEvent {
    Started { grab: bool },
    Ended,
}

/// The visible "input is being watched" indicator. Required for the hook group.
pub trait HookIndicator: Send + Sync {
    /// Show (Started) or hide (Ended). `false` or a panic means it could not be shown: nothing starts.
    fn show(&self, ev: HookIndicatorEvent) -> bool;
    /// Polled by the watchdog while a hook runs; `false` (or a panic) ends the hook with `indicatorFailed`.
    fn alive(&self) -> bool {
        true
    }
}

/// Debug/test indicator: one stderr line per change. The CLI refuses it in a release build.
pub struct StderrIndicator;
impl HookIndicator for StderrIndicator {
    fn show(&self, ev: HookIndicatorEvent) -> bool {
        eprintln!("monio-host input-hook-indicator {ev:?}");
        true
    }
}

/// Host-owner configuration of both groups. No field installs a hook or injects anything.
#[derive(Clone)]
pub struct InputHookConfig {
    /// `--input-hook-policy`: without it both groups are `backendUnavailable` + `policyMissing`.
    pub policy: Option<Arc<HookPolicy>>,
    pub hook: Option<Arc<dyn InputHookProvider>>,
    pub inject: Option<Arc<dyn InputInjectProvider>>,
    pub indicator: Option<Arc<dyn HookIndicator>>,
    pub clock: Arc<dyn HookClock>,
}

impl Default for InputHookConfig {
    fn default() -> Self {
        Self {
            policy: None,
            hook: None,
            inject: None,
            indicator: None,
            clock: Arc::new(SystemHookClock),
        }
    }
}

/// Load the policy file: absolute path, a regular file (no symlink) owned by this uid, not writable by group or
/// others, at most 64 KiB, then [`parse_policy`].
pub fn load_policy(path: &std::path::Path) -> Result<HookPolicy, String> {
    if !path.is_absolute() {
        return Err("--input-hook-policy needs an ABSOLUTE path".into());
    }
    let md = std::fs::symlink_metadata(path).map_err(|e| format!("policy file: {e}"))?;
    if !md.file_type().is_file() {
        return Err("policy file must be a regular file (not a symlink)".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if md.uid() != unsafe { libc::geteuid() } {
            return Err("policy file must be owned by this user".into());
        }
        if md.mode() & 0o022 != 0 {
            return Err("policy file must not be writable by group or others".into());
        }
    }
    if md.len() > MAX_POLICY_BYTES {
        return Err("policy file is larger than 64 KiB".into());
    }
    let s = std::fs::read_to_string(path).map_err(|e| format!("policy file: {e}"))?;
    parse_policy(&s)
}

/// What the dispatcher knows about the calling session.
pub(crate) struct Caller<'a> {
    pub session: &'a str,
    pub caps: &'a HashSet<String>,
    pub writable: &'a AtomicBool,
}

struct Active {
    id: String,
    owner: String,
    mode: HookMode,
    filter: Filter,
    block: HashSet<EventClass>,
    rate: RateWindow,
    ring: Ring,
    seq: u64,
    started_ms: u64,
    max_ms: u64,
    heartbeat_ms: u64,
    last_beat: u64,
    ended: Option<&'static str>,
    finalized: bool,
    dropped_rate: u64,
    suppressed_secure: u64,
    secure_seen: bool,
}

#[derive(Default)]
struct Table {
    /// The one hook of this host (kept after it ends so the owner can drain it, until the owner's session ends).
    slot: Option<Active>,
    /// Keys currently held and the latest modifier mask, from raw events (never leaves the host).
    held: HashSet<String>,
    last_mods: u32,
}

struct Inner {
    cfg: InputHookConfig,
    table: Mutex<Table>,
    cv: Condvar,
    closed: AtomicBool,
    inject_counts: Mutex<HashMap<String, (u64, RateWindow)>>,
}

pub(crate) struct InputHookHost {
    inner: Arc<Inner>,
}

fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn err(code: ErrorCode, stage: &str, reason: &str, msg: &str) -> RpcError {
    RpcError::new(code, stage, msg).reason(reason)
}

fn require(c: &Caller, cap: &str, stage: &str) -> Result<(), RpcError> {
    if c.caps.contains(cap) {
        return Ok(());
    }
    Err(RpcError::new(
        ErrorCode::NotAuthorized,
        stage,
        format!("capability {cap} was not granted to this session"),
    )
    .reason("notGranted")
    .next("session.open"))
}

fn random_id() -> String {
    let mut b = [0u8; 8];
    let _ = getrandom::fill(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn indicator_ok(i: &Arc<dyn HookIndicator>, ev: HookIndicatorEvent) -> bool {
    catch_unwind(AssertUnwindSafe(|| i.show(ev))).unwrap_or(false)
}

fn class_names(v: &HashSet<EventClass>) -> Vec<EventClass> {
    let mut out: Vec<EventClass> = [
        EventClass::PointerMove,
        EventClass::Button,
        EventClass::Wheel,
        EventClass::Key,
    ]
    .into_iter()
    .filter(|c| v.contains(c))
    .collect();
    out.dedup();
    out
}

impl Inner {
    /// Mark the running hook ended (first reason wins). Returns whether it was running.
    fn end(&self, reason: &'static str, owner: Option<&str>) -> bool {
        let mut t = lock(&self.table);
        let Some(a) = t.slot.as_mut() else {
            return false;
        };
        if owner.is_some_and(|o| o != a.owner) || a.ended.is_some() {
            return false;
        }
        a.ended = Some(reason);
        self.cv.notify_all();
        true
    }

    /// Remove the OS hook and hide the indicator for an ended hook (once). Never called with the table lock held.
    fn finalize(&self) {
        let need = {
            let mut t = lock(&self.table);
            let need = match t.slot.as_mut() {
                Some(a) if a.ended.is_some() && !a.finalized => {
                    a.finalized = true;
                    true
                }
                _ => false,
            };
            if need {
                t.held.clear();
                t.last_mods = 0;
            }
            need
        };
        if need {
            if let Some(h) = &self.cfg.hook {
                h.remove_hook();
            }
            if let Some(i) = &self.cfg.indicator {
                let _ = indicator_ok(i, HookIndicatorEvent::Ended);
            }
            self.cv.notify_all();
        }
    }

    /// The per-event callback (runs on the provider's thread). Escape chord first, then secure input, class filter
    /// and redaction, rate, ring. Only a running grab whose block list names the class ever blocks.
    fn on_event(&self, raw: RawEvent) -> GrabDecision {
        let secure = raw.class == EventClass::Key
            && self
                .cfg
                .hook
                .as_ref()
                .is_some_and(|h| h.secure_input_active());
        let now = self.cfg.clock.now_ms();
        let chord = self
            .cfg
            .policy
            .as_ref()
            .and_then(|p| p.escape_chord.clone());
        let mut t = lock(&self.table);
        t.last_mods = raw.modifiers;
        if raw.class == EventClass::Key
            && let Some(k) = &raw.key
        {
            match raw.kind.as_str() {
                "keyDown" => {
                    t.held.insert(k.clone());
                }
                "keyUp" => {
                    t.held.remove(k);
                }
                _ => {}
            }
        }
        let Some(a) = t.slot.as_mut().filter(|a| a.ended.is_none()) else {
            return GrabDecision::Pass;
        };
        if let Some(c) = &chord {
            if c.matches(&raw) {
                a.ended = Some("escapeChord");
                self.cv.notify_all();
                return GrabDecision::Pass;
            }
            if c.owns(&raw) {
                return GrabDecision::Pass;
            }
        }
        if secure {
            a.suppressed_secure += 1;
            a.secure_seen = true;
            return GrabDecision::Pass;
        }
        let Some(mut ev) = redact(&a.filter, &raw) else {
            return GrabDecision::Pass;
        };
        if !a.rate.admit(now, 1) {
            a.dropped_rate += 1;
            return GrabDecision::Pass;
        }
        a.seq += 1;
        ev.seq = a.seq;
        ev.t_ms = now.saturating_sub(a.started_ms);
        a.ring.push(ev);
        self.cv.notify_all();
        if a.mode == HookMode::Grab && a.block.contains(&raw.class) {
            GrabDecision::Block
        } else {
            GrabDecision::Pass
        }
    }

    fn chord_held(&self) -> bool {
        let Some(c) = self
            .cfg
            .policy
            .as_ref()
            .and_then(|p| p.escape_chord.clone())
        else {
            return false;
        };
        let t = lock(&self.table);
        t.held.contains(&c.key) || t.last_mods & c.mods == c.mods
    }
}

/// Watchdog of one hook: duration ceiling, heartbeat, indicator health, host exit. Ends with the hook.
fn watchdog(inner: Weak<Inner>, id: String) {
    loop {
        std::thread::sleep(Duration::from_millis(20));
        let Some(inner) = inner.upgrade() else { return };
        let (running, reason) = {
            let mut t = lock(&inner.table);
            let Some(a) = t.slot.as_mut().filter(|a| a.id == id) else {
                return;
            };
            if a.finalized {
                return;
            }
            let now = inner.cfg.clock.now_ms();
            let r = if a.ended.is_some() {
                None
            } else if now.saturating_sub(a.started_ms) >= a.max_ms {
                Some("limitReached")
            } else if now.saturating_sub(a.last_beat) >= a.heartbeat_ms {
                Some("heartbeatLost")
            } else if inner.closed.load(Ordering::SeqCst) {
                Some("hostExit")
            } else {
                None
            };
            (a.ended.is_none(), r)
        };
        if let Some(r) = reason {
            inner.end(r, None);
        } else if running
            && let Some(i) = &inner.cfg.indicator
            && !catch_unwind(AssertUnwindSafe(|| i.alive())).unwrap_or(false)
        {
            inner.end("indicatorFailed", None);
        }
        inner.finalize();
    }
}

impl InputHookHost {
    pub(crate) fn new(cfg: Option<InputHookConfig>) -> Self {
        Self {
            inner: Arc::new(Inner {
                cfg: cfg.unwrap_or_default(),
                table: Mutex::new(Table::default()),
                cv: Condvar::new(),
                closed: AtomicBool::new(false),
                inject_counts: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// `(deniedReason, detail)` when the hook group cannot be served.
    fn hook_unavailable(&self) -> Option<(&'static str, &'static str)> {
        let c = &self.inner.cfg;
        if c.policy.is_none() {
            return Some(("policyMissing", "no --input-hook-policy"));
        }
        match &c.hook {
            None => return Some(("backendUnavailable", "noProvider")),
            Some(h) => {
                if let Some(d) = h.unavailable() {
                    return Some(("backendUnavailable", d));
                }
            }
        }
        if c.indicator.is_none() {
            return Some(("indicatorMissing", "no input-hook indicator installed"));
        }
        None
    }

    fn inject_unavailable(&self) -> Option<(&'static str, &'static str)> {
        let c = &self.inner.cfg;
        if c.policy.as_ref().is_none_or(|p| p.inject.is_none()) {
            return Some(("policyMissing", "no inject section in --input-hook-policy"));
        }
        match &c.inject {
            None => Some(("backendUnavailable", "noProvider")),
            Some(i) => i.unavailable().map(|d| ("backendUnavailable", d)),
        }
    }

    #[cfg_attr(not(feature = "input-hook"), allow(dead_code))]
    pub(crate) fn hook_group_state(&self) -> &'static str {
        if self.hook_unavailable().is_none() {
            "available"
        } else {
            "backendUnavailable"
        }
    }

    #[cfg_attr(not(feature = "input-inject"), allow(dead_code))]
    pub(crate) fn inject_group_state(&self) -> &'static str {
        if self.inject_unavailable().is_none() {
            "available"
        } else {
            "backendUnavailable"
        }
    }

    /// Why `capability` cannot be granted: `None` when it is not one of these groups' (the caller decides),
    /// `Some(None)` when it can, `Some(Some(reason))` otherwise. A group whose feature is off is left to the caller
    /// (`notCompiledIn`). Permissions are read, never requested.
    pub(crate) fn missing_reason(&self, capability: &str) -> Option<Option<&'static str>> {
        let c = &self.inner.cfg;
        match capability {
            "input.hook.listen" | "input.hook.listen.keys" | "input.hook.grab"
                if cfg!(feature = "input-hook") =>
            {
                if let Some((r, _)) = self.hook_unavailable() {
                    return Some(Some(r));
                }
                let (p, h) = (c.policy.as_ref()?, c.hook.as_ref()?);
                let why = match capability {
                    "input.hook.listen.keys" if p.keys != KeysPolicy::All => Some("policy"),
                    "input.hook.grab" if !p.allow_grab => Some("policy"),
                    "input.hook.grab" if h.preflight(HookMode::Grab) != Some(true) => {
                        Some("consentNeeded")
                    }
                    _ if h.preflight(HookMode::Listen) != Some(true) => Some("consentNeeded"),
                    _ => None,
                };
                Some(why)
            }
            "input.inject" | "input.inject.keys" if cfg!(feature = "input-inject") => {
                if let Some((r, _)) = self.inject_unavailable() {
                    return Some(Some(r));
                }
                let i = c.inject.as_ref()?;
                Some((i.preflight() != Some(true)).then_some("consentNeeded"))
            }
            _ => None,
        }
    }

    pub(crate) fn describe(&self, id: &str, v: &mut Value) {
        let c = &self.inner.cfg;
        v["mcp"] = json!("never");
        if id == "input-hook" {
            if let Some((r, d)) = self.hook_unavailable() {
                v["deniedReason"] = json!(r);
                v["detail"] = json!(d);
            }
            if let Some(h) = &c.hook {
                v["provider"] = json!(h.name());
                v["simulated"] = json!(h.is_simulated());
                v["secureInputActive"] = json!(h.secure_input_active());
            }
            if let Some(p) = &c.policy {
                v["policy"] = json!({"classes": p.classes, "keys": p.keys, "rate": p.rate,
                    "maxDurationSeconds": p.max_duration_s, "allowGrab": p.allow_grab,
                    "escapeChord": p.escape_chord.is_some(), "heartbeatSeconds": p.heartbeat_s,
                    "bufferEvents": p.buffer_events});
            }
        } else {
            if let Some((r, d)) = self.inject_unavailable() {
                v["deniedReason"] = json!(r);
                v["detail"] = json!(d);
            }
            if let Some(i) = &c.inject {
                v["provider"] = json!(i.name());
                v["simulated"] = json!(i.is_simulated());
            }
            if let Some(ip) = c.policy.as_ref().and_then(|p| p.inject.as_ref()) {
                v["policy"] = json!({"ratePerSecond": ip.rate_per_second, "maxPerSession": ip.max_per_session});
            }
        }
    }

    /// `inputhook.start`. The ONLY path that installs a hook (test `inputhook_one_call_site.rs`).
    pub(crate) fn start_hook(&self, c: &Caller, p: &Value) -> Result<Value, RpcError> {
        let stage = "inputhook.start";
        require(c, "input.hook.listen", stage)?;
        if !c.writable.load(Ordering::SeqCst) {
            return Err(RpcError::new(ErrorCode::Stopped, stage, "session stopped"));
        }
        let grab = match p.get("grab") {
            None => false,
            Some(v) => v.as_bool().ok_or_else(|| {
                RpcError::new(ErrorCode::BadRequest, stage, "grab must be a boolean")
            })?,
        };
        if grab {
            require(c, "input.hook.grab", stage)?;
        }
        if let Some((r, d)) = self.hook_unavailable() {
            return Err(err(ErrorCode::Unsupported, stage, r, d));
        }
        if self.inner.closed.load(Ordering::SeqCst) {
            return Err(RpcError::new(
                ErrorCode::Stopped,
                stage,
                "host is shutting down",
            ));
        }
        let cfg = &self.inner.cfg;
        let (Some(policy), Some(hook), Some(ind)) = (&cfg.policy, &cfg.hook, &cfg.indicator) else {
            return Err(err(
                ErrorCode::Unsupported,
                stage,
                "backendUnavailable",
                "not configured",
            ));
        };
        if grab {
            if !policy.allow_grab {
                return Err(err(
                    ErrorCode::NotAuthorized,
                    stage,
                    "policy",
                    "the host-owner policy does not allow grab",
                ));
            }
            if policy.escape_chord.is_none() {
                return Err(err(
                    ErrorCode::NotAuthorized,
                    stage,
                    "escapeChordMissing",
                    "grab needs an escape chord in the policy",
                ));
            }
        }
        let strings = |k: &str| -> Result<Option<Vec<EventClass>>, RpcError> {
            let Some(v) = p.get(k) else { return Ok(None) };
            let arr = v.as_array().ok_or_else(|| {
                RpcError::new(
                    ErrorCode::BadRequest,
                    stage,
                    format!("{k} must be a string array"),
                )
            })?;
            let mut out = vec![];
            for s in arr {
                let c = s.as_str().and_then(EventClass::parse).ok_or_else(|| {
                    RpcError::new(
                        ErrorCode::BadRequest,
                        stage,
                        format!("{k}: pointer-move|button|wheel|key"),
                    )
                })?;
                out.push(c);
            }
            Ok(Some(out))
        };
        let classes: HashSet<EventClass> = match strings("classes")? {
            None => policy.classes.iter().copied().collect(),
            Some(v) => {
                if v.iter().any(|c| !policy.classes.contains(c)) {
                    return Err(above_ceiling(stage, "an event class"));
                }
                v.into_iter().collect()
            }
        };
        if classes.is_empty() {
            return Err(RpcError::new(
                ErrorCode::BadRequest,
                stage,
                "classes must not be empty",
            ));
        }
        let block: HashSet<EventClass> =
            strings("block")?.unwrap_or_default().into_iter().collect();
        if grab && block.is_empty() {
            return Err(RpcError::new(
                ErrorCode::BadRequest,
                stage,
                "grab needs a non-empty block list",
            ));
        }
        if !grab && !block.is_empty() {
            return Err(RpcError::new(
                ErrorCode::BadRequest,
                stage,
                "block is only valid with grab",
            ));
        }
        if block.iter().any(|b| !classes.contains(b)) {
            return Err(RpcError::new(
                ErrorCode::BadRequest,
                stage,
                "block must be a subset of classes",
            ));
        }
        let num = |k: &str| p.get(k).and_then(Value::as_u64);
        let rate = session_limit(stage, "rate", num("rate"), policy.rate as u64)?;
        let dur = session_limit(
            stage,
            "maxDurationSeconds",
            num("maxDurationSeconds"),
            policy.max_duration_s,
        )?;
        let mode = if grab {
            HookMode::Grab
        } else {
            HookMode::Listen
        };
        if hook.preflight(mode) != Some(true) {
            return Err(err(
                ErrorCode::ConsentNeeded,
                stage,
                "consentNeeded",
                "Input Monitoring / Accessibility is not granted; monio never prompts",
            )
            .next("openSettings"));
        }
        let keys_granted =
            c.caps.contains("input.hook.listen.keys") && policy.keys == KeysPolicy::All;
        let filter = Filter::new(classes.clone(), policy.keys, keys_granted);
        let effective_keys = filter.keys;
        let now = cfg.clock.now_ms();
        let id = random_id();
        {
            let mut t = lock(&self.inner.table);
            if t.slot.as_ref().is_some_and(|a| !a.finalized) {
                return Err(err(
                    ErrorCode::Busy,
                    stage,
                    "hookBusy",
                    "a hook is already running in this host",
                ));
            }
            if !indicator_ok(ind, HookIndicatorEvent::Started { grab }) {
                return Err(err(
                    ErrorCode::Denied,
                    stage,
                    "indicatorFailed",
                    "the indicator could not be shown; nothing started",
                ));
            }
            t.held.clear();
            t.slot = Some(Active {
                id: id.clone(),
                owner: c.session.to_string(),
                mode,
                filter,
                block: block.clone(),
                rate: RateWindow::new(rate),
                ring: Ring::new(policy.buffer_events),
                seq: 0,
                started_ms: now,
                max_ms: dur.saturating_mul(1000),
                heartbeat_ms: policy.heartbeat_s * 1000,
                last_beat: now,
                ended: None,
                finalized: false,
                dropped_rate: 0,
                suppressed_secure: 0,
                secure_seen: false,
            });
        }
        let weak = Arc::downgrade(&self.inner);
        let sink: HookSink = Arc::new(move |e: RawEvent| match weak.upgrade() {
            Some(i) => i.on_event(e),
            None => GrabDecision::Pass,
        });
        if let Err(e) = hook.install_hook(mode, sink) {
            lock(&self.inner.table).slot = None;
            let _ = indicator_ok(ind, HookIndicatorEvent::Ended);
            return Err(e);
        }
        // A stop that raced this start must not leave a hook behind for a stopped session.
        if !c.writable.load(Ordering::SeqCst) {
            self.inner.end("sessionEnded", Some(c.session));
            self.inner.finalize();
            return Err(RpcError::new(ErrorCode::Stopped, stage, "session stopped"));
        }
        let (w, id2) = (Arc::downgrade(&self.inner), id.clone());
        std::thread::spawn(move || watchdog(w, id2));
        Ok(
            json!({"hookId": id, "mode": if grab {"grab"} else {"listen"},
            "classes": class_names(&classes), "block": class_names(&block), "keys": effective_keys,
            "rate": rate, "maxDurationSeconds": dur, "heartbeatSeconds": policy.heartbeat_s,
            "escapeChord": policy.escape_chord.is_some(),
            "provider": hook.name(), "simulated": hook.is_simulated()}),
        )
    }

    /// `inputhook.stop|state|poll`. Only the owning session sees its hook; others see `idle` / `notFound`.
    pub(crate) fn call(&self, method: &str, c: &Caller, p: &Value) -> Result<Value, RpcError> {
        let now = self.inner.cfg.clock.now_ms();
        let secure = self
            .inner
            .cfg
            .hook
            .as_ref()
            .is_some_and(|h| h.secure_input_active());
        match method {
            "inputhook.stop" => {
                let stopped = self.inner.end("stopped", Some(c.session));
                self.inner.finalize();
                Ok(json!({"stopped": stopped}))
            }
            "inputhook.state" => {
                let mut t = lock(&self.inner.table);
                let Some(a) = t.slot.as_mut().filter(|a| a.owner == c.session) else {
                    return Ok(json!({"state": "idle", "secureInputActive": secure}));
                };
                a.last_beat = now;
                Ok(
                    json!({"state": if a.ended.is_some() {"ended"} else {"running"}, "reason": a.ended,
                    "hookId": a.id, "mode": if a.mode == HookMode::Grab {"grab"} else {"listen"},
                    "buffered": a.ring.len(), "delivered": a.seq, "droppedRate": a.dropped_rate,
                    "droppedOverflow": a.ring.dropped_overflow, "suppressedSecure": a.suppressed_secure,
                    "secureInputActive": secure, "secureSeen": a.secure_seen}),
                )
            }
            "inputhook.poll" => {
                let max = p
                    .get("max")
                    .and_then(Value::as_u64)
                    .unwrap_or(256)
                    .clamp(1, 1024) as usize;
                let wait = Duration::from_millis(
                    p.get("timeoutMs")
                        .and_then(Value::as_u64)
                        .unwrap_or(0)
                        .min(5000),
                );
                let deadline = std::time::Instant::now() + wait;
                let mut t = lock(&self.inner.table);
                loop {
                    let Some(a) = t.slot.as_mut().filter(|a| a.owner == c.session) else {
                        return Err(err(
                            ErrorCode::NotFound,
                            "inputhook.poll",
                            "noHook",
                            "no hook in this session",
                        ));
                    };
                    a.last_beat = self.inner.cfg.clock.now_ms();
                    let left = deadline.saturating_duration_since(std::time::Instant::now());
                    if !a.ring.is_empty()
                        || a.ended.is_some()
                        || left.is_zero()
                        || !c.writable.load(Ordering::SeqCst)
                    {
                        let events = a.ring.drain(max);
                        return Ok(json!({"hookId": a.id, "events": events,
                            "state": if a.ended.is_some() {"ended"} else {"running"}, "reason": a.ended,
                            "remaining": a.ring.len(), "droppedRate": a.dropped_rate,
                            "droppedOverflow": a.ring.dropped_overflow, "suppressedSecure": a.suppressed_secure,
                            "secureInputActive": secure}));
                    }
                    t = self
                        .inner
                        .cv
                        .wait_timeout(t, left.min(Duration::from_millis(100)))
                        .unwrap_or_else(|p| p.into_inner())
                        .0;
                }
            }
            _ => Err(RpcError::new(
                ErrorCode::Unsupported,
                method,
                "unknown method",
            )),
        }
    }

    /// `inputinject.send`. The ONLY path that injects (test `inputhook_one_call_site.rs`). `resolve` maps the
    /// session-approved target to (native window id, size, screen origin if known).
    #[allow(clippy::type_complexity)]
    pub(crate) fn send_inject(
        &self,
        c: &Caller,
        p: &Value,
        resolve: &dyn Fn(&str) -> Result<(String, [u32; 2], Option<[f64; 2]>), RpcError>,
    ) -> Result<Value, RpcError> {
        let stage = "inputinject.send";
        require(c, "input.inject", stage)?;
        if !c.writable.load(Ordering::SeqCst) {
            return Err(RpcError::new(
                ErrorCode::Stopped,
                stage,
                "session stopped; nothing injected",
            ));
        }
        if let Some((r, d)) = self.inject_unavailable() {
            return Err(err(ErrorCode::Unsupported, stage, r, d));
        }
        let cfg = &self.inner.cfg;
        let (Some(ip), Some(prov)) = (
            cfg.policy.as_ref().and_then(|p| p.inject.clone()),
            &cfg.inject,
        ) else {
            return Err(err(
                ErrorCode::Unsupported,
                stage,
                "backendUnavailable",
                "not configured",
            ));
        };
        if prov.preflight() != Some(true) {
            return Err(err(
                ErrorCode::ConsentNeeded,
                stage,
                "consentNeeded",
                "Accessibility / post-event access is not granted; monio never prompts",
            )
            .next("openSettings"));
        }
        let Some(target) = p.get("target").and_then(Value::as_str) else {
            return Err(err(
                ErrorCode::BadRequest,
                stage,
                "scopeRequired",
                "target (an approved window) is required",
            ));
        };
        let (wid, size, origin) = resolve(target)?;
        let mut evs = parse_inject_events(p.get("events").unwrap_or(&Value::Null), &wid, size)?;
        if evs.iter().any(|e| e.kind.is_key()) {
            require(c, "input.inject.keys", stage)?;
            if prov.secure_input_active() {
                return Err(err(
                    ErrorCode::NotAuthorized,
                    stage,
                    "secureField",
                    "secure input is active; keys are never injected",
                ));
            }
        }
        if self.inner.chord_held() {
            return Err(err(
                ErrorCode::NotAuthorized,
                stage,
                "escapeChordHeld",
                "the escape chord is held; nothing injected",
            ));
        }
        for e in &mut evs {
            if let (Some(pt), Some(o)) = (e.point, origin) {
                e.screen = Some([o[0] + pt[0], o[1] + pt[1]]);
            }
        }
        let n = evs.len() as u64;
        {
            let mut m = lock(&self.inner.inject_counts);
            let entry = m
                .entry(c.session.to_string())
                .or_insert_with(|| (0, RateWindow::new(ip.rate_per_second as u64)));
            if entry.0 + n > ip.max_per_session {
                return Err(err(
                    ErrorCode::ResourceLimit,
                    stage,
                    "sessionCapReached",
                    "injected-event cap for this session reached",
                ));
            }
            if !entry.1.admit(cfg.clock.now_ms(), n) {
                return Err(err(
                    ErrorCode::ResourceLimit,
                    stage,
                    "rateLimited",
                    "injection rate ceiling",
                )
                .retryable());
            }
            entry.0 += n;
        }
        if !c.writable.load(Ordering::SeqCst) {
            return Err(RpcError::new(
                ErrorCode::Stopped,
                stage,
                "session stopped; nothing injected",
            ));
        }
        let mut sent = 0u64;
        for e in &evs {
            prov.inject(e)?;
            sent += 1;
        }
        Ok(
            json!({"sent": sent, "target": target, "provider": prov.name(), "simulated": prov.is_simulated()}),
        )
    }

    pub(crate) fn inject_state(&self, c: &Caller) -> Result<Value, RpcError> {
        require(c, "input.inject", "inputinject.state")?;
        let ip = self
            .inner
            .cfg
            .policy
            .as_ref()
            .and_then(|p| p.inject.clone());
        let sent = lock(&self.inner.inject_counts)
            .get(c.session)
            .map(|e| e.0)
            .unwrap_or(0);
        Ok(
            json!({"sent": sent, "maxPerSession": ip.as_ref().map(|i| i.max_per_session),
            "ratePerSecond": ip.as_ref().map(|i| i.rate_per_second),
            "available": self.inject_unavailable().is_none()}),
        )
    }

    /// Session stop/close, lease expiry and client disconnect: the owner's hook ends now and its buffer is dropped.
    pub(crate) fn session_ended(&self, session: &str) {
        self.inner.end("sessionEnded", Some(session));
        self.inner.finalize();
        let mut t = lock(&self.inner.table);
        if t.slot
            .as_ref()
            .is_some_and(|a| a.owner == session && a.finalized)
        {
            t.slot = None;
        }
        drop(t);
        lock(&self.inner.inject_counts).remove(session);
    }

    /// Host shutdown (SIGTERM/SIGINT path and `RunningHost` drop): nothing starts afterwards, the hook ends.
    pub(crate) fn host_exit(&self) {
        self.inner.closed.store(true, Ordering::SeqCst);
        self.inner.end("hostExit", None);
        self.inner.finalize();
    }
}

/// REAL macOS providers on top of the monio library (CGEventTap listen/grab, CGEventPost simulate). Compiled on
/// macOS with the features; NOT RUN by any test (needs the owner's Input Monitoring / Accessibility grant). Owner-run
/// commands: native/README.md, section "Input hook and inject (G14)".
#[cfg(target_os = "macos")]
pub mod mac {
    use super::*;

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn CGPreflightListenEventAccess() -> bool;
        fn CGPreflightPostEventAccess() -> bool;
        fn AXIsProcessTrusted() -> bool;
    }
    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn IsSecureEventInputEnabled() -> u8;
    }

    /// Read-only permission probes: none of these prompts.
    pub fn listen_access() -> bool {
        unsafe { CGPreflightListenEventAccess() }
    }
    pub fn post_access() -> bool {
        unsafe { CGPreflightPostEventAccess() }
    }
    pub fn accessibility() -> bool {
        unsafe { AXIsProcessTrusted() }
    }
    pub fn secure_input() -> bool {
        unsafe { IsSecureEventInputEnabled() != 0 }
    }

    /// monio's `InputOrigin` -> host provenance. Only positive self-injection evidence becomes `synthetic`;
    /// everything else (including any future variant) is `unknown`. Never `physical`.
    pub fn provenance_of(o: &monio::InputOrigin) -> Provenance {
        match o {
            monio::InputOrigin::Injected { .. } => Provenance::Synthetic,
            _ => Provenance::Unknown,
        }
    }

    fn button_name(b: Option<monio::Button>) -> Option<String> {
        b.map(|b| match b {
            monio::Button::Left => "left".into(),
            monio::Button::Right => "right".into(),
            monio::Button::Middle => "middle".into(),
            other => format!("button{}", other.number()),
        })
    }

    /// monio event -> raw event (the host redacts it before anything leaves).
    pub fn to_raw(e: &monio::Event) -> Option<RawEvent> {
        use monio::EventType as T;
        let prov = provenance_of(&e.origin);
        let mods = e.mask & (MOD_SHIFT | MOD_CTRL | MOD_ALT | MOD_CMD | MOD_CAPS);
        let kind = match e.event_type {
            T::KeyPressed => "keyDown",
            T::KeyReleased => "keyUp",
            T::KeyTyped => "typed",
            T::MouseMoved => "move",
            T::MouseDragged => "drag",
            T::MousePressed => "down",
            T::MouseReleased => "up",
            T::MouseClicked => "click",
            T::MouseWheel => "wheel",
            T::HookEnabled | T::HookDisabled => return None,
        };
        let mut r = match e.event_type {
            T::KeyPressed | T::KeyReleased | T::KeyTyped => {
                let kb = e.keyboard.as_ref()?;
                RawEvent::key(kind, &format!("{:?}", kb.key), kb.char, mods, prov)
            }
            T::MouseWheel => {
                let w = e.wheel.as_ref()?;
                let d = w.delta;
                let (dx, dy) = match w.direction {
                    monio::ScrollDirection::Up => (0.0, d),
                    monio::ScrollDirection::Down => (0.0, -d),
                    monio::ScrollDirection::Left => (-d, 0.0),
                    monio::ScrollDirection::Right => (d, 0.0),
                };
                RawEvent::wheel(dx, dy, prov)
            }
            T::MouseMoved | T::MouseDragged => {
                let m = e.mouse.as_ref()?;
                RawEvent::pointer(kind, m.x, m.y, prov)
            }
            _ => {
                let m = e.mouse.as_ref()?;
                let mut r = RawEvent::button(kind, "left", m.x, m.y, prov);
                r.button = button_name(m.button);
                r
            }
        };
        r.modifiers = mods;
        Some(r)
    }

    /// REAL global hook (monio `Hook::run_async` / `grab_async`, one CGEventTap). NOT RUN in tests.
    #[cfg(feature = "input-hook")]
    #[derive(Default)]
    pub struct MacInputHook {
        hook: Mutex<Option<monio::Hook>>,
    }

    #[cfg(feature = "input-hook")]
    impl InputHookProvider for MacInputHook {
        fn name(&self) -> &'static str {
            "macos-cgeventtap"
        }
        fn is_simulated(&self) -> bool {
            false
        }
        fn preflight(&self, mode: HookMode) -> Option<bool> {
            Some(match mode {
                HookMode::Listen => listen_access(),
                // An active (blocking) tap needs Accessibility as well as Input Monitoring.
                HookMode::Grab => listen_access() && accessibility(),
            })
        }
        fn secure_input_active(&self) -> bool {
            secure_input()
        }
        fn install_hook(&self, mode: HookMode, sink: HookSink) -> Result<(), RpcError> {
            let mut g = lock(&self.hook);
            if g.is_some() {
                return Err(RpcError::new(
                    ErrorCode::Busy,
                    "inputhook.start",
                    "hook already installed",
                ));
            }
            let h = monio::Hook::new();
            let r = match mode {
                HookMode::Listen => h.run_async(move |e: &monio::Event| {
                    if let Some(r) = to_raw(e) {
                        sink(r);
                    }
                }),
                HookMode::Grab => {
                    h.grab_async(move |e: &monio::Event| match to_raw(e).map(|r| sink(r)) {
                        Some(GrabDecision::Block) => None,
                        _ => Some(e.clone()),
                    })
                }
            };
            r.map_err(|e| {
                RpcError::new(
                    ErrorCode::Internal,
                    "inputhook.start",
                    format!("monio hook failed: {e}"),
                )
                .reason("hookFailed")
            })?;
            *g = Some(h);
            Ok(())
        }
        fn remove_hook(&self) {
            let h = lock(&self.hook).take();
            if let Some(h) = h {
                let _ = h.stop();
            }
        }
    }

    fn key_of(name: &str) -> Option<monio::Key> {
        use monio::Key as K;
        const LETTERS: [K; 26] = [
            K::KeyA,
            K::KeyB,
            K::KeyC,
            K::KeyD,
            K::KeyE,
            K::KeyF,
            K::KeyG,
            K::KeyH,
            K::KeyI,
            K::KeyJ,
            K::KeyK,
            K::KeyL,
            K::KeyM,
            K::KeyN,
            K::KeyO,
            K::KeyP,
            K::KeyQ,
            K::KeyR,
            K::KeyS,
            K::KeyT,
            K::KeyU,
            K::KeyV,
            K::KeyW,
            K::KeyX,
            K::KeyY,
            K::KeyZ,
        ];
        const DIGITS: [K; 10] = [
            K::Num0,
            K::Num1,
            K::Num2,
            K::Num3,
            K::Num4,
            K::Num5,
            K::Num6,
            K::Num7,
            K::Num8,
            K::Num9,
        ];
        const FKEYS: [K; 24] = [
            K::F1,
            K::F2,
            K::F3,
            K::F4,
            K::F5,
            K::F6,
            K::F7,
            K::F8,
            K::F9,
            K::F10,
            K::F11,
            K::F12,
            K::F13,
            K::F14,
            K::F15,
            K::F16,
            K::F17,
            K::F18,
            K::F19,
            K::F20,
            K::F21,
            K::F22,
            K::F23,
            K::F24,
        ];
        let b = name.as_bytes();
        if b.len() == 4 && name.starts_with("Key") && b[3].is_ascii_uppercase() {
            return Some(LETTERS[(b[3] - b'A') as usize]);
        }
        if b.len() == 4 && name.starts_with("Num") && b[3].is_ascii_digit() {
            return Some(DIGITS[(b[3] - b'0') as usize]);
        }
        if let Some(n) = name.strip_prefix('F').and_then(|n| n.parse::<usize>().ok())
            && (1..=24).contains(&n)
        {
            return Some(FKEYS[n - 1]);
        }
        Some(match name {
            "ShiftLeft" => K::ShiftLeft,
            "ShiftRight" => K::ShiftRight,
            "ControlLeft" => K::ControlLeft,
            "ControlRight" => K::ControlRight,
            "AltLeft" => K::AltLeft,
            "AltRight" => K::AltRight,
            "MetaLeft" => K::MetaLeft,
            "MetaRight" => K::MetaRight,
            "CapsLock" => K::CapsLock,
            "Escape" => K::Escape,
            "ArrowUp" => K::ArrowUp,
            "ArrowDown" => K::ArrowDown,
            "ArrowLeft" => K::ArrowLeft,
            "ArrowRight" => K::ArrowRight,
            "Home" => K::Home,
            "End" => K::End,
            "PageUp" => K::PageUp,
            "PageDown" => K::PageDown,
            "Tab" => K::Tab,
            "Space" => K::Space,
            "Enter" => K::Enter,
            "Backspace" => K::Backspace,
            "Delete" => K::Delete,
            _ => return None,
        })
    }

    fn button_of(s: &str) -> monio::Button {
        match s {
            "right" => monio::Button::Right,
            "middle" => monio::Button::Middle,
            _ => monio::Button::Left,
        }
    }

    /// REAL injector (monio simulate: CGEventPost with this process's provenance tag, so the host's own hook reports
    /// these events as `synthetic`). NOT RUN in tests.
    #[cfg(feature = "input-inject")]
    pub struct MacInputInject;

    #[cfg(feature = "input-inject")]
    impl InputInjectProvider for MacInputInject {
        fn name(&self) -> &'static str {
            "macos-cgeventpost"
        }
        fn is_simulated(&self) -> bool {
            false
        }
        fn preflight(&self) -> Option<bool> {
            Some(post_access())
        }
        fn secure_input_active(&self) -> bool {
            secure_input()
        }
        fn inject(&self, e: &InjectEvent) -> Result<(), RpcError> {
            let fail = |m: String| {
                RpcError::new(ErrorCode::Internal, "inputinject.send", m).reason("injectFailed")
            };
            let at = || {
                e.screen.ok_or_else(|| {
                    RpcError::new(
                        ErrorCode::Unsupported,
                        "inputinject.send",
                        "window origin unknown (no window provider)",
                    )
                    .reason("windowGeometryUnavailable")
                })
            };
            let r = match e.kind {
                InjectKind::KeyDown | InjectKind::KeyUp => {
                    let k = e
                        .key
                        .as_deref()
                        .and_then(key_of)
                        .ok_or_else(|| fail("unknown key".into()))?;
                    if e.kind == InjectKind::KeyDown {
                        monio::key_press(k)
                    } else {
                        monio::key_release(k)
                    }
                }
                InjectKind::Move => {
                    let [x, y] = at()?;
                    monio::mouse_move(x, y)
                }
                InjectKind::Down | InjectKind::Up | InjectKind::Click => {
                    let [x, y] = at()?;
                    monio::mouse_move(x, y).and_then(|_| match e.kind {
                        InjectKind::Down => monio::mouse_press(button_of(&e.button)),
                        InjectKind::Up => monio::mouse_release(button_of(&e.button)),
                        _ => monio::mouse_click(button_of(&e.button)),
                    })
                }
                InjectKind::Wheel => {
                    let [x, y] = at()?;
                    monio::mouse_move(x, y).and_then(|_| {
                        monio::scroll(e.delta[0], e.delta[1], monio::ScrollPhase::Discrete)
                    })
                }
            };
            r.map_err(|e| fail(format!("monio simulate failed: {e}")))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        /// Provenance passthrough of the REAL mapping (pure function; no OS call): unknown stays unknown.
        #[test]
        fn real_mapping_never_claims_physical() {
            assert_eq!(
                provenance_of(&monio::InputOrigin::Unknown),
                Provenance::Unknown
            );
            assert_eq!(
                provenance_of(&monio::InputOrigin::Injected {
                    injector: monio::InjectorIdentity::ThisMonioSession
                }),
                Provenance::Synthetic
            );
            assert!(key_of("KeyQ").is_some() && key_of("F24").is_some() && key_of("rm").is_none());
        }
    }
}
