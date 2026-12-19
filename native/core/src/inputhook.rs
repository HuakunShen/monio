//! Groups `input-hook` and `input-inject` (PARITY G14): monio's global input hook, grab and simulate, exposed through
//! the host as two strictly separate, default-off groups. This module has no OS code: the wire types, the host-owner
//! policy (parsing and validation), key redaction, the escape chord, rate windows, the bounded event ring and the
//! provider traits. [`SyntheticInputHook`] and [`SyntheticInputInject`] are SIMULATED providers (scriptable event
//! feed, scriptable permission and secure-input probes); the REAL macOS provider lives in the host crate.
//!
//! Hard rules this module encodes (each has a test here or in `host/tests/inputhook_*.rs`):
//! - Printable key content never leaves the host unless the policy says `keys: all` AND the session holds
//!   `input.hook.listen.keys`; otherwise the key name is [`REDACTED`] and no character is carried. Only a fixed
//!   whitelist of non-printable keys (modifiers, Escape, F-keys, arrows, Home/End/PageUp/PageDown) is ever named
//!   under `keys: modifiers` (fail closed: an unknown name is redacted).
//! - The escape chord needs at least two modifiers and a non-printable key; its key events are never delivered.
//! - Provenance is passed through from the provider; [`Provenance::Unknown`] is never upgraded.
use crate::error::{ErrorCode, RpcError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Hard ceilings no policy may exceed.
pub const HARD_MAX_RATE: u32 = 1000;
pub const HARD_MAX_DURATION_S: u64 = 3600;
pub const HARD_MAX_BUFFER: usize = 8192;
pub const DEFAULT_BUFFER: usize = 1024;
pub const DEFAULT_HEARTBEAT_S: u64 = 10;
pub const HARD_MAX_HEARTBEAT_S: u64 = 60;
pub const HARD_MAX_INJECT_RATE: u32 = 500;
pub const HARD_MAX_INJECT_PER_SESSION: u64 = 1_000_000;
pub const MAX_INJECT_PER_CALL: usize = 64;
pub const MAX_POLICY_BYTES: u64 = 64 * 1024;
/// Key name delivered instead of any key the policy does not let through.
pub const REDACTED: &str = "redacted";

/// Modifier bits (same layout as monio's `state` mask: shift, ctrl, alt, meta, caps lock).
pub const MOD_SHIFT: u32 = 1;
pub const MOD_CTRL: u32 = 1 << 1;
pub const MOD_ALT: u32 = 1 << 2;
pub const MOD_CMD: u32 = 1 << 3;
pub const MOD_CAPS: u32 = 1 << 4;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EventClass {
    PointerMove,
    Button,
    Wheel,
    Key,
}

impl EventClass {
    pub fn parse(s: &str) -> Option<Self> {
        serde_json::from_value(Value::String(s.into())).ok()
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeysPolicy {
    #[default]
    None,
    Modifiers,
    All,
}

/// Where an event came from, as far as the provider can tell. `Unknown` is NOT physical (see
/// docs/input-provenance-cross-platform-handoff.md); the REAL macOS mapping never produces `Physical`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provenance {
    Physical,
    Synthetic,
    Unknown,
}

/// Non-printable keys that may be named under `keys: modifiers`. Everything else is printable or an editing key and
/// is redacted (Tab, Enter, Backspace, Delete and Space reveal typing too).
pub const NAMED_KEYS: &[&str] = &[
    "ShiftLeft",
    "ShiftRight",
    "ControlLeft",
    "ControlRight",
    "AltLeft",
    "AltRight",
    "MetaLeft",
    "MetaRight",
    "CapsLock",
    "Escape",
    "F1",
    "F2",
    "F3",
    "F4",
    "F5",
    "F6",
    "F7",
    "F8",
    "F9",
    "F10",
    "F11",
    "F12",
    "F13",
    "F14",
    "F15",
    "F16",
    "F17",
    "F18",
    "F19",
    "F20",
    "F21",
    "F22",
    "F23",
    "F24",
    "ArrowUp",
    "ArrowDown",
    "ArrowLeft",
    "ArrowRight",
    "Home",
    "End",
    "PageUp",
    "PageDown",
];

pub fn is_named_key(k: &str) -> bool {
    NAMED_KEYS.contains(&k)
}

/// Keys `inputinject.send` accepts (monio `Key` names). Letters, digits, the named keys and common editing keys.
pub fn is_injectable_key(k: &str) -> bool {
    let b = k.as_bytes();
    (b.len() == 4 && k.starts_with("Key") && b[3].is_ascii_uppercase())
        || (b.len() == 4 && k.starts_with("Num") && b[3].is_ascii_digit())
        || is_named_key(k)
        || matches!(k, "Tab" | "Space" | "Enter" | "Backspace" | "Delete")
}

fn mods_list(mask: u32) -> Vec<&'static str> {
    let mut v = vec![];
    for (b, n) in [
        (MOD_SHIFT, "shift"),
        (MOD_CTRL, "ctrl"),
        (MOD_ALT, "alt"),
        (MOD_CMD, "cmd"),
        (MOD_CAPS, "capsLock"),
    ] {
        if mask & b != 0 {
            v.push(n);
        }
    }
    v
}

/// One event as a provider reports it (never leaves the host as is; see [`redact`]).
#[derive(Clone, Debug, PartialEq)]
pub struct RawEvent {
    pub class: EventClass,
    /// move | drag | down | up | click | wheel | keyDown | keyUp | typed
    pub kind: String,
    /// monio `Key` name for key events.
    pub key: Option<String>,
    /// Character of a typed event (printable content).
    pub ch: Option<char>,
    pub modifiers: u32,
    pub x: f64,
    pub y: f64,
    pub button: Option<String>,
    pub delta: [f64; 2],
    pub provenance: Provenance,
}

impl RawEvent {
    pub fn pointer(kind: &str, x: f64, y: f64, provenance: Provenance) -> Self {
        Self {
            class: EventClass::PointerMove,
            kind: kind.into(),
            key: None,
            ch: None,
            modifiers: 0,
            x,
            y,
            button: None,
            delta: [0.0, 0.0],
            provenance,
        }
    }
    pub fn button(kind: &str, button: &str, x: f64, y: f64, provenance: Provenance) -> Self {
        Self {
            class: EventClass::Button,
            button: Some(button.into()),
            ..Self::pointer(kind, x, y, provenance)
        }
    }
    pub fn wheel(dx: f64, dy: f64, provenance: Provenance) -> Self {
        Self {
            class: EventClass::Wheel,
            delta: [dx, dy],
            ..Self::pointer("wheel", 0.0, 0.0, provenance)
        }
    }
    pub fn key(
        kind: &str,
        key: &str,
        ch: Option<char>,
        modifiers: u32,
        provenance: Provenance,
    ) -> Self {
        Self {
            class: EventClass::Key,
            key: Some(key.into()),
            ch,
            modifiers,
            ..Self::pointer(kind, 0.0, 0.0, provenance)
        }
    }
}

/// One event as the owning session receives it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEvent {
    pub seq: u64,
    pub t_ms: u64,
    pub class: EventClass,
    pub kind: String,
    pub provenance: Provenance,
    pub modifiers: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub char: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub button: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dx: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dy: Option<f64>,
}

/// What one hook delivers: its classes and the effective key policy (`all` only with the keys capability).
#[derive(Clone, Debug)]
pub struct Filter {
    pub classes: HashSet<EventClass>,
    pub keys: KeysPolicy,
}

impl Filter {
    /// `keys: all` is effective only when the session also holds `input.hook.listen.keys`; otherwise `modifiers`.
    pub fn new(classes: HashSet<EventClass>, policy_keys: KeysPolicy, keys_granted: bool) -> Self {
        let keys = match (policy_keys, keys_granted) {
            (KeysPolicy::All, true) => KeysPolicy::All,
            (KeysPolicy::All, false) => KeysPolicy::Modifiers,
            (k, _) => k,
        };
        Self { classes, keys }
    }
}

/// The redaction point: every event a session receives passes through here (seq and time are stamped later).
pub fn redact(f: &Filter, e: &RawEvent) -> Option<HookEvent> {
    if !f.classes.contains(&e.class) {
        return None;
    }
    let mut out = HookEvent {
        seq: 0,
        t_ms: 0,
        class: e.class,
        kind: e.kind.clone(),
        provenance: e.provenance,
        modifiers: mods_list(e.modifiers),
        key: None,
        char: None,
        x: None,
        y: None,
        button: None,
        dx: None,
        dy: None,
    };
    match e.class {
        EventClass::Key => {
            if e.kind == "typed" && f.keys != KeysPolicy::All {
                return None; // a typed event is content; only `all` carries it
            }
            let name = e.key.clone().unwrap_or_default();
            out.key = Some(match f.keys {
                KeysPolicy::All => name,
                KeysPolicy::Modifiers if is_named_key(&name) => name,
                _ => REDACTED.into(),
            });
            if f.keys == KeysPolicy::All {
                out.char = e.ch.map(String::from);
            }
        }
        EventClass::PointerMove | EventClass::Button => {
            out.x = Some(e.x);
            out.y = Some(e.y);
            out.button = e.button.clone();
        }
        EventClass::Wheel => {
            out.dx = Some(e.delta[0]);
            out.dy = Some(e.delta[1]);
        }
    }
    Some(out)
}

/// Escape chord: at least two modifiers plus one named (non-printable) key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chord {
    pub mods: u32,
    pub key: String,
}

impl Chord {
    pub fn parse(s: &str) -> Result<Self, String> {
        let mut mods = 0;
        let mut key: Option<String> = None;
        for part in s.split('+').map(|p| p.trim().to_ascii_lowercase()) {
            let m = match part.as_str() {
                "ctrl" | "control" => MOD_CTRL,
                "opt" | "option" | "alt" => MOD_ALT,
                "cmd" | "command" | "meta" | "super" => MOD_CMD,
                "shift" => MOD_SHIFT,
                _ => 0,
            };
            if m != 0 {
                if mods & m != 0 {
                    return Err(format!("modifier {part} repeated"));
                }
                mods |= m;
                continue;
            }
            if key.is_some() {
                return Err("an escape chord has exactly one non-modifier key".into());
            }
            let k = match part.as_str() {
                "esc" | "escape" => "Escape".to_string(),
                p if p.starts_with('f')
                    && p[1..].parse::<u8>().is_ok_and(|n| (1..=24).contains(&n)) =>
                {
                    format!("F{}", &p[1..])
                }
                p => {
                    return Err(format!(
                        "escape chord key {p} must be esc or f1..f24 (never a printable key)"
                    ));
                }
            };
            key = Some(k);
        }
        let key = key.ok_or("escape chord has no key")?;
        if mods.count_ones() < 2 {
            return Err("escape chord needs at least two modifiers".into());
        }
        Ok(Self { mods, key })
    }

    /// The key of the chord, pressed while all its modifiers are held.
    pub fn matches(&self, e: &RawEvent) -> bool {
        e.class == EventClass::Key
            && e.kind == "keyDown"
            && e.key.as_deref() == Some(self.key.as_str())
            && e.modifiers & self.mods == self.mods
    }

    /// Any event of the chord key (down, up, typed): never delivered.
    pub fn owns(&self, e: &RawEvent) -> bool {
        e.class == EventClass::Key && e.key.as_deref() == Some(self.key.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InjectPolicy {
    pub rate_per_second: u32,
    pub max_per_session: u64,
}

/// Host-owner policy (`--input-hook-policy FILE`, JSON). Without one, both groups are `policyMissing`.
#[derive(Clone, Debug)]
pub struct HookPolicy {
    pub classes: Vec<EventClass>,
    pub keys: KeysPolicy,
    pub rate: u32,
    pub max_duration_s: u64,
    pub escape_chord: Option<Chord>,
    pub allow_grab: bool,
    pub heartbeat_s: u64,
    pub buffer_events: usize,
    /// Group `input-inject` needs this section (`policyMissing` otherwise).
    pub inject: Option<InjectPolicy>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PolicyFile {
    classes: Vec<String>,
    #[serde(default)]
    keys: Option<String>,
    rate: u32,
    max_duration_seconds: u64,
    indicator: bool,
    #[serde(default)]
    escape_chord: Option<String>,
    #[serde(default)]
    allow_grab: bool,
    #[serde(default)]
    heartbeat_seconds: Option<u64>,
    #[serde(default)]
    buffer_events: Option<usize>,
    #[serde(default)]
    inject: Option<InjectFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct InjectFile {
    rate_per_second: u32,
    max_per_session: u64,
}

/// Parse and validate a policy. Every out-of-range value is an error (never clamped silently).
pub fn parse_policy(json: &str) -> Result<HookPolicy, String> {
    let f: PolicyFile = serde_json::from_str(json).map_err(|e| format!("policy: {e}"))?;
    if !f.indicator {
        return Err("policy: indicator must be true (a visible indicator is required)".into());
    }
    let mut classes = vec![];
    for c in &f.classes {
        let c = EventClass::parse(c)
            .ok_or_else(|| format!("policy: unknown class {c} (pointer-move|button|wheel|key)"))?;
        if !classes.contains(&c) {
            classes.push(c);
        }
    }
    if classes.is_empty() {
        return Err("policy: classes must not be empty".into());
    }
    let keys = match f.keys.as_deref() {
        None | Some("none") => KeysPolicy::None,
        Some("modifiers") => KeysPolicy::Modifiers,
        Some("all") => KeysPolicy::All,
        Some(k) => return Err(format!("policy: keys {k} (none|modifiers|all)")),
    };
    if !(1..=HARD_MAX_RATE).contains(&f.rate) {
        return Err(format!("policy: rate must be 1..={HARD_MAX_RATE}"));
    }
    if !(1..=HARD_MAX_DURATION_S).contains(&f.max_duration_seconds) {
        return Err(format!(
            "policy: maxDurationSeconds must be 1..={HARD_MAX_DURATION_S}"
        ));
    }
    let heartbeat_s = f.heartbeat_seconds.unwrap_or(DEFAULT_HEARTBEAT_S);
    if !(1..=HARD_MAX_HEARTBEAT_S).contains(&heartbeat_s) {
        return Err(format!(
            "policy: heartbeatSeconds must be 1..={HARD_MAX_HEARTBEAT_S}"
        ));
    }
    let buffer_events = f.buffer_events.unwrap_or(DEFAULT_BUFFER);
    if !(1..=HARD_MAX_BUFFER).contains(&buffer_events) {
        return Err(format!(
            "policy: bufferEvents must be 1..={HARD_MAX_BUFFER}"
        ));
    }
    let escape_chord = match f.escape_chord.as_deref() {
        None => None,
        Some(s) => Some(Chord::parse(s).map_err(|e| format!("policy: escapeChord: {e}"))?),
    };
    if f.allow_grab && escape_chord.is_none() {
        return Err("policy: allowGrab needs an escapeChord".into());
    }
    let inject = match f.inject {
        None => None,
        Some(i) => {
            if !(1..=HARD_MAX_INJECT_RATE).contains(&i.rate_per_second) {
                return Err(format!(
                    "policy: inject.ratePerSecond must be 1..={HARD_MAX_INJECT_RATE}"
                ));
            }
            if !(1..=HARD_MAX_INJECT_PER_SESSION).contains(&i.max_per_session) {
                return Err(format!(
                    "policy: inject.maxPerSession must be 1..={HARD_MAX_INJECT_PER_SESSION}"
                ));
            }
            Some(InjectPolicy {
                rate_per_second: i.rate_per_second,
                max_per_session: i.max_per_session,
            })
        }
    };
    Ok(HookPolicy {
        classes,
        keys,
        rate: f.rate,
        max_duration_s: f.max_duration_seconds,
        escape_chord,
        allow_grab: f.allow_grab,
        heartbeat_s,
        buffer_events,
        inject,
    })
}

pub fn above_ceiling(stage: &str, what: &str) -> RpcError {
    RpcError::new(
        ErrorCode::BadRequest,
        stage,
        format!("{what} is above the host-owner policy ceiling"),
    )
    .reason("limitAboveCeiling")
}

/// A session may ask lower than the policy, never higher. Zero is refused.
pub fn session_limit(
    stage: &str,
    what: &str,
    asked: Option<u64>,
    ceiling: u64,
) -> Result<u64, RpcError> {
    match asked {
        None => Ok(ceiling),
        Some(0) => Err(RpcError::new(
            ErrorCode::BadRequest,
            stage,
            format!("{what} must be positive"),
        )),
        Some(n) if n > ceiling => Err(above_ceiling(stage, what)),
        Some(n) => Ok(n),
    }
}

/// Fixed one-second window counter.
#[derive(Debug, Clone)]
pub struct RateWindow {
    pub limit: u64,
    start_ms: u64,
    count: u64,
}

impl RateWindow {
    pub fn new(limit: u64) -> Self {
        Self {
            limit,
            start_ms: 0,
            count: 0,
        }
    }
    /// Whether `n` more fit in the window that contains `now_ms` (counted when they do).
    pub fn admit(&mut self, now_ms: u64, n: u64) -> bool {
        if now_ms.saturating_sub(self.start_ms) >= 1000 || now_ms < self.start_ms {
            self.start_ms = now_ms;
            self.count = 0;
        }
        if self.count + n > self.limit {
            return false;
        }
        self.count += n;
        true
    }
}

/// Bounded in-memory ring; the oldest event is dropped (and counted) when full. Nothing is written to disk.
#[derive(Debug)]
pub struct Ring {
    buf: VecDeque<HookEvent>,
    cap: usize,
    pub dropped_overflow: u64,
}

impl Ring {
    pub fn new(cap: usize) -> Self {
        Self {
            buf: VecDeque::new(),
            cap: cap.clamp(1, HARD_MAX_BUFFER),
            dropped_overflow: 0,
        }
    }
    pub fn push(&mut self, e: HookEvent) {
        if self.buf.len() >= self.cap {
            self.buf.pop_front();
            self.dropped_overflow += 1;
        }
        self.buf.push_back(e);
    }
    pub fn drain(&mut self, max: usize) -> Vec<HookEvent> {
        let n = max.min(self.buf.len());
        self.buf.drain(..n).collect()
    }
    pub fn len(&self) -> usize {
        self.buf.len()
    }
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }
    pub fn clear(&mut self) {
        self.buf.clear();
    }
}

pub trait HookClock: Send + Sync {
    fn now_ms(&self) -> u64;
}

#[derive(Debug, Default)]
pub struct SystemHookClock;
impl HookClock for SystemHookClock {
    fn now_ms(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }
}

/// Manually advanced clock for tests.
#[derive(Debug, Default, Clone)]
pub struct FakeHookClock(pub Arc<AtomicU64>);
impl FakeHookClock {
    pub fn advance(&self, ms: u64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}
impl HookClock for FakeHookClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum HookMode {
    Listen,
    Grab,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GrabDecision {
    Pass,
    Block,
}

/// The host's per-event callback. Returns whether a grab blocks the event (listen hooks ignore the answer).
pub type HookSink = Arc<dyn Fn(RawEvent) -> GrabDecision + Send + Sync>;

/// Global input hook backend. `install_hook` has exactly one call site in the host (`inputhook.start`).
pub trait InputHookProvider: Send + Sync {
    fn name(&self) -> &'static str;
    fn is_simulated(&self) -> bool;
    /// Some(detail) when this backend cannot run on this platform (e.g. `platformNotImplemented`).
    fn unavailable(&self) -> Option<&'static str> {
        None
    }
    /// OS permission for `mode`, read WITHOUT prompting (macOS: CGPreflightListenEventAccess for listen,
    /// AXIsProcessTrusted for grab). None when it cannot be read (treated as not granted).
    fn preflight(&self, mode: HookMode) -> Option<bool>;
    /// macOS secure event input (a password field has focus somewhere).
    fn secure_input_active(&self) -> bool;
    fn install_hook(&self, mode: HookMode, sink: HookSink) -> Result<(), RpcError>;
    /// Idempotent. After it returns no event reaches the sink and nothing is blocked.
    fn remove_hook(&self);
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum InjectKind {
    Move,
    Down,
    Up,
    Click,
    Wheel,
    KeyDown,
    KeyUp,
}

impl InjectKind {
    pub fn is_key(self) -> bool {
        matches!(self, InjectKind::KeyDown | InjectKind::KeyUp)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct InjectEvent {
    pub kind: InjectKind,
    /// Native id of the approved target window (the session scope).
    pub window_id: String,
    /// Window-relative point (pointer kinds).
    pub point: Option<[f64; 2]>,
    /// Screen point when the host knows the window origin (needed by the REAL provider for pointer kinds).
    pub screen: Option<[f64; 2]>,
    pub button: String,
    pub key: Option<String>,
    pub delta: [f64; 2],
}

/// Validate `events` of `inputinject.send` against the window size. Pointer points must lie inside the window.
pub fn parse_inject_events(
    v: &Value,
    window_id: &str,
    size: [u32; 2],
) -> Result<Vec<InjectEvent>, RpcError> {
    let bad = |m: String| RpcError::new(ErrorCode::BadRequest, "inputinject.send", m);
    let arr = v
        .as_array()
        .ok_or_else(|| bad("events must be an array".into()))?;
    if arr.is_empty() || arr.len() > MAX_INJECT_PER_CALL {
        return Err(bad(format!("events: 1..={MAX_INJECT_PER_CALL} per call")));
    }
    let mut out = vec![];
    for e in arr {
        let kind = match e.get("kind").and_then(Value::as_str) {
            Some("move") => InjectKind::Move,
            Some("down") => InjectKind::Down,
            Some("up") => InjectKind::Up,
            Some("click") => InjectKind::Click,
            Some("wheel") => InjectKind::Wheel,
            Some("keyDown") => InjectKind::KeyDown,
            Some("keyUp") => InjectKind::KeyUp,
            _ => {
                return Err(bad("kind: move|down|up|click|wheel|keyDown|keyUp".into()));
            }
        };
        let num = |k: &str| e.get(k).and_then(Value::as_f64);
        let mut ev = InjectEvent {
            kind,
            window_id: window_id.into(),
            point: None,
            screen: None,
            button: e
                .get("button")
                .and_then(Value::as_str)
                .unwrap_or("left")
                .into(),
            key: None,
            delta: [num("dx").unwrap_or(0.0), num("dy").unwrap_or(0.0)],
        };
        if kind.is_key() {
            let k = e.get("key").and_then(Value::as_str).unwrap_or("");
            if !is_injectable_key(k) {
                return Err(bad(format!("key {k:?} is not injectable")));
            }
            ev.key = Some(k.into());
        } else {
            let (Some(x), Some(y)) = (num("x"), num("y")) else {
                return Err(bad("pointer events need x and y (window-relative)".into()));
            };
            if !(x.is_finite() && y.is_finite())
                || x < 0.0
                || y < 0.0
                || x > size[0] as f64
                || y > size[1] as f64
            {
                return Err(RpcError::new(
                    ErrorCode::BadRequest,
                    "inputinject.send",
                    "point is outside the approved window",
                )
                .reason("outsideWindow"));
            }
            if !matches!(ev.button.as_str(), "left" | "right" | "middle") {
                return Err(bad("button left|right|middle".into()));
            }
            ev.point = Some([x, y]);
        }
        out.push(ev);
    }
    Ok(out)
}

/// Event injection backend. `inject` has exactly one call site in the host (`inputinject.send`).
pub trait InputInjectProvider: Send + Sync {
    fn name(&self) -> &'static str;
    fn is_simulated(&self) -> bool;
    fn unavailable(&self) -> Option<&'static str> {
        None
    }
    /// macOS: CGPreflightPostEventAccess, read without prompting. None = unknown (treated as not granted).
    fn preflight(&self) -> Option<bool>;
    fn secure_input_active(&self) -> bool;
    fn inject(&self, e: &InjectEvent) -> Result<(), RpcError>;
}

/// Backend placeholder for an OS this slice does not implement: always `backendUnavailable` +
/// `platformNotImplemented`, never installs anything.
pub struct UnimplementedPlatform;
impl InputHookProvider for UnimplementedPlatform {
    fn name(&self) -> &'static str {
        "none"
    }
    fn is_simulated(&self) -> bool {
        false
    }
    fn unavailable(&self) -> Option<&'static str> {
        Some("platformNotImplemented")
    }
    fn preflight(&self, _: HookMode) -> Option<bool> {
        None
    }
    fn secure_input_active(&self) -> bool {
        false
    }
    fn install_hook(&self, _: HookMode, _: HookSink) -> Result<(), RpcError> {
        Err(RpcError::new(
            ErrorCode::Unsupported,
            "inputhook.start",
            "not implemented on this platform",
        )
        .reason("platformNotImplemented"))
    }
    fn remove_hook(&self) {}
}
impl InputInjectProvider for UnimplementedPlatform {
    fn name(&self) -> &'static str {
        "none"
    }
    fn is_simulated(&self) -> bool {
        false
    }
    fn unavailable(&self) -> Option<&'static str> {
        Some("platformNotImplemented")
    }
    fn preflight(&self) -> Option<bool> {
        None
    }
    fn secure_input_active(&self) -> bool {
        false
    }
    fn inject(&self, _: &InjectEvent) -> Result<(), RpcError> {
        Err(RpcError::new(
            ErrorCode::Unsupported,
            "inputinject.send",
            "not implemented on this platform",
        )
        .reason("platformNotImplemented"))
    }
}

/// SIMULATED hook: tests push events with [`SyntheticInputHook::feed`] and read back what the host decided. With
/// `lab()` a generator thread also emits a fixed script while installed (pointer, a printable key with its
/// character, a modifier, a button, a wheel) so a `--synthetic` host child has events to deliver.
pub struct SyntheticInputHook {
    sink: Mutex<Option<(HookMode, HookSink)>>,
    pub secure: AtomicBool,
    pub listen_ok: Mutex<Option<bool>>,
    pub grab_ok: Mutex<Option<bool>>,
    pub fail_install: AtomicBool,
    pub installs: AtomicU64,
    pub removes: AtomicU64,
    /// (event, decision) for every event delivered to an installed sink.
    pub decisions: Mutex<Vec<(RawEvent, GrabDecision)>>,
    lab: bool,
    generation: Arc<AtomicU64>,
}

impl Default for SyntheticInputHook {
    fn default() -> Self {
        Self {
            sink: Mutex::new(None),
            secure: AtomicBool::new(false),
            listen_ok: Mutex::new(Some(true)),
            grab_ok: Mutex::new(Some(true)),
            fail_install: AtomicBool::new(false),
            installs: AtomicU64::new(0),
            removes: AtomicU64::new(0),
            decisions: Mutex::new(vec![]),
            lab: false,
            generation: Arc::new(AtomicU64::new(0)),
        }
    }
}

impl SyntheticInputHook {
    pub fn lab() -> Self {
        Self {
            lab: true,
            ..Self::default()
        }
    }
    pub fn is_installed(&self) -> bool {
        self.sink.lock().unwrap().is_some()
    }
    pub fn mode(&self) -> Option<HookMode> {
        self.sink.lock().unwrap().as_ref().map(|s| s.0)
    }
    /// Deliver one event as the OS would. None when no hook is installed.
    pub fn feed(&self, e: RawEvent) -> Option<GrabDecision> {
        let sink = self.sink.lock().unwrap().as_ref().map(|s| s.1.clone())?;
        let d = sink(e.clone());
        self.decisions.lock().unwrap().push((e, d));
        Some(d)
    }
    /// The lab script (one cycle).
    pub fn lab_script() -> Vec<RawEvent> {
        use Provenance::Unknown as U;
        vec![
            RawEvent::pointer("move", 10.0, 20.0, U),
            RawEvent::key("keyDown", "KeyA", None, 0, U),
            RawEvent::key("typed", "KeyA", Some('a'), 0, U),
            RawEvent::key("keyUp", "KeyA", None, 0, U),
            RawEvent::key("keyDown", "ShiftLeft", None, MOD_SHIFT, U),
            RawEvent::key("keyUp", "ShiftLeft", None, 0, U),
            RawEvent::button("down", "left", 11.0, 21.0, U),
            RawEvent::button("up", "left", 11.0, 21.0, U),
            RawEvent::wheel(0.0, -3.0, U),
        ]
    }
}

impl InputHookProvider for SyntheticInputHook {
    fn name(&self) -> &'static str {
        "synthetic"
    }
    fn is_simulated(&self) -> bool {
        true
    }
    fn preflight(&self, mode: HookMode) -> Option<bool> {
        match mode {
            HookMode::Listen => *self.listen_ok.lock().unwrap(),
            HookMode::Grab => *self.grab_ok.lock().unwrap(),
        }
    }
    fn secure_input_active(&self) -> bool {
        self.secure.load(Ordering::SeqCst)
    }
    fn install_hook(&self, mode: HookMode, sink: HookSink) -> Result<(), RpcError> {
        if self.fail_install.load(Ordering::SeqCst) {
            return Err(RpcError::new(
                ErrorCode::Internal,
                "inputhook.start",
                "SIMULATED install failure",
            ));
        }
        let mut g = self.sink.lock().unwrap();
        if g.is_some() {
            return Err(RpcError::new(
                ErrorCode::Busy,
                "inputhook.start",
                "a hook is already installed",
            ));
        }
        *g = Some((mode, sink.clone()));
        self.installs.fetch_add(1, Ordering::SeqCst);
        let my_gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        if self.lab {
            eprintln!("monio-host input-hook SIMULATED installed mode={mode:?}");
            let generation = self.generation.clone();
            std::thread::spawn(move || {
                let script = SyntheticInputHook::lab_script();
                'outer: loop {
                    for e in &script {
                        if generation.load(Ordering::SeqCst) != my_gen {
                            break 'outer;
                        }
                        sink(e.clone());
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            });
        }
        Ok(())
    }
    fn remove_hook(&self) {
        if self.sink.lock().unwrap().take().is_some() {
            self.generation.fetch_add(1, Ordering::SeqCst);
            self.removes.fetch_add(1, Ordering::SeqCst);
            if self.lab {
                eprintln!("monio-host input-hook SIMULATED removed");
            }
        }
    }
}

/// SIMULATED injector. Every injected event is recorded and, when linked to a [`SyntheticInputHook`], fed back into
/// it tagged `synthetic` (as the REAL macOS backend tags its own events for its own event tap).
pub struct SyntheticInputInject {
    pub hook: Option<Arc<SyntheticInputHook>>,
    pub sent: Mutex<Vec<InjectEvent>>,
    pub post_ok: Mutex<Option<bool>>,
    pub secure: AtomicBool,
}

impl SyntheticInputInject {
    pub fn new(hook: Option<Arc<SyntheticInputHook>>) -> Self {
        Self {
            hook,
            sent: Mutex::new(vec![]),
            post_ok: Mutex::new(Some(true)),
            secure: AtomicBool::new(false),
        }
    }
}

impl InputInjectProvider for SyntheticInputInject {
    fn name(&self) -> &'static str {
        "synthetic"
    }
    fn is_simulated(&self) -> bool {
        true
    }
    fn preflight(&self) -> Option<bool> {
        *self.post_ok.lock().unwrap()
    }
    fn secure_input_active(&self) -> bool {
        self.secure.load(Ordering::SeqCst)
            || self.hook.as_ref().is_some_and(|h| h.secure_input_active())
    }
    fn inject(&self, e: &InjectEvent) -> Result<(), RpcError> {
        self.sent.lock().unwrap().push(e.clone());
        if let Some(h) = &self.hook {
            let p = Provenance::Synthetic;
            let [x, y] = e.point.unwrap_or([0.0, 0.0]);
            let raw = match e.kind {
                InjectKind::Move => RawEvent::pointer("move", x, y, p),
                InjectKind::Down => RawEvent::button("down", &e.button, x, y, p),
                InjectKind::Up => RawEvent::button("up", &e.button, x, y, p),
                InjectKind::Click => RawEvent::button("click", &e.button, x, y, p),
                InjectKind::Wheel => RawEvent::wheel(e.delta[0], e.delta[1], p),
                InjectKind::KeyDown => {
                    RawEvent::key("keyDown", e.key.as_deref().unwrap_or(""), None, 0, p)
                }
                InjectKind::KeyUp => {
                    RawEvent::key("keyUp", e.key.as_deref().unwrap_or(""), None, 0, p)
                }
            };
            h.feed(raw);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn all_classes() -> HashSet<EventClass> {
        [
            EventClass::PointerMove,
            EventClass::Button,
            EventClass::Wheel,
            EventClass::Key,
        ]
        .into_iter()
        .collect()
    }
    const POLICY: &str = r#"{"classes":["pointer-move","button","wheel","key"],"rate":100,
        "maxDurationSeconds":60,"indicator":true,"escapeChord":"ctrl+opt+cmd+esc","allowGrab":true}"#;

    /// The redaction marker: whether a delivered event carries the printable content `a` anywhere.
    fn leaks(e: &Option<HookEvent>) -> bool {
        let s = serde_json::to_string(e).unwrap();
        s.contains("\"a\"") || s.contains("KeyA")
    }

    #[test]
    fn printable_keys_are_redacted_unless_all_and_capability() {
        let down = RawEvent::key("keyDown", "KeyA", Some('a'), MOD_SHIFT, Provenance::Unknown);
        let typed = RawEvent::key("typed", "KeyA", Some('a'), 0, Provenance::Unknown);
        for (keys, cap) in [
            (KeysPolicy::None, false),
            (KeysPolicy::None, true),
            (KeysPolicy::Modifiers, true),
            (KeysPolicy::All, false),
        ] {
            let f = Filter::new(all_classes(), keys, cap);
            let d = redact(&f, &down);
            assert!(!leaks(&d), "{keys:?}/{cap}: {d:?}");
            assert_eq!(d.as_ref().unwrap().key.as_deref(), Some(REDACTED));
            assert_eq!(
                d.as_ref().unwrap().modifiers,
                vec!["shift"],
                "modifier state still given"
            );
            assert!(
                redact(&f, &typed).is_none(),
                "typed content dropped under {keys:?}/{cap}"
            );
        }
        // Positive control: keys:all + capability carries the content, so the marker check can fail.
        let f = Filter::new(all_classes(), KeysPolicy::All, true);
        assert!(leaks(&redact(&f, &down)));
        assert_eq!(redact(&f, &typed).unwrap().char.as_deref(), Some("a"));
    }

    #[test]
    fn modifiers_policy_names_only_whitelisted_keys() {
        let f = Filter::new(all_classes(), KeysPolicy::Modifiers, false);
        for (k, named) in [
            ("ShiftLeft", true),
            ("Escape", true),
            ("F5", true),
            ("ArrowLeft", true),
            ("Enter", false),
            ("Tab", false),
            ("Space", false),
            ("Backspace", false),
            ("Num1", false),
            ("Slash", false),
            ("SomethingNew", false),
        ] {
            let e = redact(
                &f,
                &RawEvent::key("keyDown", k, None, 0, Provenance::Unknown),
            )
            .unwrap();
            assert_eq!(e.key.as_deref() == Some(k), named, "{k}");
        }
        let none = Filter::new(all_classes(), KeysPolicy::None, true);
        let e = redact(
            &none,
            &RawEvent::key("keyDown", "ShiftLeft", None, MOD_SHIFT, Provenance::Unknown),
        )
        .unwrap();
        assert_eq!(e.key.as_deref(), Some(REDACTED), "keys:none names nothing");
    }

    #[test]
    fn classes_filter_and_provenance_passthrough() {
        let f = Filter::new(
            [EventClass::PointerMove].into_iter().collect(),
            KeysPolicy::None,
            false,
        );
        assert!(redact(&f, &RawEvent::wheel(0.0, 1.0, Provenance::Unknown)).is_none());
        for p in [
            Provenance::Unknown,
            Provenance::Synthetic,
            Provenance::Physical,
        ] {
            let e = redact(&f, &RawEvent::pointer("move", 1.0, 2.0, p)).unwrap();
            assert_eq!(e.provenance, p, "never rewritten");
        }
        let s = serde_json::to_value(redact(
            &f,
            &RawEvent::pointer("move", 1.0, 2.0, Provenance::Unknown),
        ))
        .unwrap();
        assert_eq!(s["provenance"], "unknown");
    }

    #[test]
    fn policy_parses_and_validates() {
        let p = parse_policy(POLICY).unwrap();
        assert_eq!(p.keys, KeysPolicy::None, "keys default none");
        assert_eq!(p.escape_chord.as_ref().unwrap().key, "Escape");
        assert_eq!(p.heartbeat_s, DEFAULT_HEARTBEAT_S);
        assert!(p.inject.is_none());
        let bad = [
            (
                r#"{"classes":["key"],"rate":1,"maxDurationSeconds":1,"indicator":false}"#,
                "indicator",
            ),
            (
                r#"{"classes":[],"rate":1,"maxDurationSeconds":1,"indicator":true}"#,
                "classes",
            ),
            (
                r#"{"classes":["mouse"],"rate":1,"maxDurationSeconds":1,"indicator":true}"#,
                "unknown class",
            ),
            (
                r#"{"classes":["key"],"rate":0,"maxDurationSeconds":1,"indicator":true}"#,
                "rate",
            ),
            (
                r#"{"classes":["key"],"rate":5000,"maxDurationSeconds":1,"indicator":true}"#,
                "rate",
            ),
            (
                r#"{"classes":["key"],"rate":1,"maxDurationSeconds":99999,"indicator":true}"#,
                "maxDuration",
            ),
            (
                r#"{"classes":["key"],"rate":1,"maxDurationSeconds":1,"indicator":true,"keys":"some"}"#,
                "keys",
            ),
            (
                r#"{"classes":["key"],"rate":1,"maxDurationSeconds":1,"indicator":true,"allowGrab":true}"#,
                "escapeChord",
            ),
            (
                r#"{"classes":["key"],"rate":1,"maxDurationSeconds":1,"indicator":true,"extra":1}"#,
                "unknown field",
            ),
            (
                r#"{"classes":["key"],"rate":1,"maxDurationSeconds":1}"#,
                "indicator",
            ),
            (
                r#"{"classes":["key"],"rate":1,"maxDurationSeconds":1,"indicator":true,"inject":{"ratePerSecond":0,"maxPerSession":1}}"#,
                "ratePerSecond",
            ),
        ];
        for (j, want) in bad {
            let e = parse_policy(j).unwrap_err();
            assert!(e.contains(want), "{j}: {e}");
        }
    }

    #[test]
    fn escape_chord_rules() {
        let c = Chord::parse("ctrl+opt+cmd+esc").unwrap();
        assert_eq!(c.mods, MOD_CTRL | MOD_ALT | MOD_CMD);
        assert!(c.matches(&RawEvent::key(
            "keyDown",
            "Escape",
            None,
            MOD_CTRL | MOD_ALT | MOD_CMD | MOD_SHIFT,
            Provenance::Unknown
        )));
        assert!(!c.matches(&RawEvent::key(
            "keyDown",
            "Escape",
            None,
            MOD_CTRL | MOD_ALT,
            Provenance::Unknown
        )));
        assert!(!c.matches(&RawEvent::key(
            "keyUp",
            "Escape",
            None,
            c.mods,
            Provenance::Unknown
        )));
        assert!(c.owns(&RawEvent::key(
            "keyUp",
            "Escape",
            None,
            0,
            Provenance::Unknown
        )));
        for bad in [
            "ctrl+esc",
            "ctrl+opt+a",
            "ctrl+opt",
            "ctrl+ctrl+esc",
            "ctrl+opt+esc+f1",
        ] {
            assert!(Chord::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(Chord::parse("shift+cmd+F12").unwrap().key, "F12");
    }

    #[test]
    fn rate_window_and_ring_bounds() {
        let mut r = RateWindow::new(3);
        assert!(r.admit(0, 2));
        assert!(!r.admit(10, 2));
        assert!(r.admit(10, 1));
        assert!(!r.admit(999, 1));
        assert!(r.admit(1000, 3));
        let mut ring = Ring::new(2);
        for i in 0..5 {
            let mut e = redact(
                &Filter::new(all_classes(), KeysPolicy::None, false),
                &RawEvent::wheel(0.0, 1.0, Provenance::Unknown),
            )
            .unwrap();
            e.seq = i;
            ring.push(e);
        }
        assert_eq!(ring.len(), 2);
        assert_eq!(ring.dropped_overflow, 3);
        assert_eq!(
            ring.drain(10).iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![3, 4],
            "oldest dropped"
        );
    }

    #[test]
    fn session_limits_never_exceed_the_policy() {
        assert_eq!(session_limit("s", "rate", None, 50).unwrap(), 50);
        assert_eq!(session_limit("s", "rate", Some(10), 50).unwrap(), 10);
        assert_eq!(
            session_limit("s", "rate", Some(51), 50)
                .unwrap_err()
                .reason
                .as_deref(),
            Some("limitAboveCeiling")
        );
        assert!(session_limit("s", "rate", Some(0), 50).is_err());
    }

    #[test]
    fn inject_events_are_validated() {
        let ok = parse_inject_events(
            &json!([{"kind":"move","x":5,"y":5},{"kind":"keyDown","key":"KeyB"}]),
            "w1",
            [100, 100],
        )
        .unwrap();
        assert_eq!(ok.len(), 2);
        assert_eq!(ok[0].point, Some([5.0, 5.0]));
        let outside =
            parse_inject_events(&json!([{"kind":"move","x":500,"y":5}]), "w1", [100, 100])
                .unwrap_err();
        assert_eq!(outside.reason.as_deref(), Some("outsideWindow"));
        for bad in [
            json!([]),
            json!([{"kind":"teleport"}]),
            json!([{"kind":"keyDown","key":"rm -rf"}]),
            json!([{"kind":"move"}]),
        ] {
            assert!(
                parse_inject_events(&bad, "w1", [100, 100]).is_err(),
                "{bad}"
            );
        }
        let many: Vec<Value> = (0..65)
            .map(|_| json!({"kind":"move","x":1,"y":1}))
            .collect();
        assert!(parse_inject_events(&Value::Array(many), "w1", [100, 100]).is_err());
    }

    #[test]
    fn synthetic_inject_feeds_its_hook_as_synthetic() {
        let h = Arc::new(SyntheticInputHook::default());
        let got = Arc::new(Mutex::new(vec![]));
        let g2 = got.clone();
        h.install_hook(
            HookMode::Listen,
            Arc::new(move |e: RawEvent| {
                g2.lock().unwrap().push(e.provenance);
                GrabDecision::Pass
            }),
        )
        .unwrap();
        let i = SyntheticInputInject::new(Some(h.clone()));
        let evs =
            parse_inject_events(&json!([{"kind":"move","x":1,"y":1}]), "w", [10, 10]).unwrap();
        i.inject(&evs[0]).unwrap();
        assert_eq!(*got.lock().unwrap(), vec![Provenance::Synthetic]);
        h.remove_hook();
        assert!(
            h.feed(RawEvent::wheel(0.0, 1.0, Provenance::Unknown))
                .is_none(),
            "nothing after removal"
        );
    }
}
