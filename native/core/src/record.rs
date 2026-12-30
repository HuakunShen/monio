//! Record model (design 05, slice R1): pure state machine, limits, provider trait, indicator hook,
//! file layout helpers and a SIMULATED provider. No OS capture code lives here.
//!
//! `SyntheticRecorder` is SIMULATED: it writes placeholder bytes, never real media.
//! Compiled only with feature `record`.

use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

// ---------------------------------------------------------------- errors

/// Typed record errors. `code()`/`reason()` give the wire strings R2 maps onto `RpcError`
/// (`Conflict/wrongState`, `BadRequest/limitAboveCeiling`, ...). Never branch on `Display` text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RecordError {
    #[error("wrong state: {event:?} in {state:?}")]
    WrongState {
        state: RecordState,
        event: &'static str,
    },
    #[error("limit above ceiling: {0}")]
    LimitAboveCeiling(&'static str),
    #[error("indicator hook failed")]
    IndicatorFailed,
    #[error("unsupported on this platform")]
    Unsupported,
    #[error("insecure directory: {0}")]
    InsecureDir(&'static str),
    #[error("source failed")]
    SourceFailed,
    /// An OS permission (Screen Recording, Microphone) is not granted; the recorder never prompts. Carries the
    /// helper's typed code (`screenRecordingNotGranted`, `microphoneNotGranted`).
    #[error("consent needed: {0}")]
    ConsentNeeded(&'static str),
    #[error("finalize failed")]
    FinalizeFailed,
    #[error("io: {0}")]
    Io(String),
    /// A virtual pointer location lies outside the recorded window or display; nothing was written.
    #[error("virtual pointer location outside the recorded target")]
    OutsideTarget,
    /// The recording does not take virtual pointer locations (sampled pointer, or no pointer track).
    #[error("recording has no virtual pointer track")]
    NotVirtual,
}

impl RecordError {
    /// Wire code family: `conflict`, `badRequest`, `unsupported`, `internal`.
    pub fn code(&self) -> &'static str {
        match self {
            Self::WrongState { .. } => "conflict",
            Self::LimitAboveCeiling(_) => "badRequest",
            Self::Unsupported => "unsupported",
            Self::ConsentNeeded(_) => "consentNeeded",
            Self::OutsideTarget => "badRequest",
            Self::NotVirtual => "conflict",
            Self::InsecureDir(_)
            | Self::IndicatorFailed
            | Self::SourceFailed
            | Self::FinalizeFailed
            | Self::Io(_) => "internal",
        }
    }
    pub fn reason(&self) -> &'static str {
        match self {
            Self::WrongState { .. } => "wrongState",
            Self::LimitAboveCeiling(_) => "limitAboveCeiling",
            Self::IndicatorFailed => "indicatorFailed",
            Self::Unsupported => "unsupported",
            Self::InsecureDir(_) => "storageUnavailable",
            Self::SourceFailed => "sourceFailed",
            Self::ConsentNeeded(_) => "consentNeeded",
            Self::FinalizeFailed => "finalizeFailed",
            Self::Io(_) => "storageUnavailable",
            Self::OutsideTarget => "outsideTarget",
            Self::NotVirtual => "noVirtualPointer",
        }
    }
}

impl From<std::io::Error> for RecordError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.kind().to_string())
    }
}

// ---------------------------------------------------------------- state machine

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RecordState {
    Idle,
    Starting,
    Recording,
    Paused,
    Finalizing,
    Done,
    Failed,
}

impl RecordState {
    pub const ALL: [RecordState; 7] = [
        Self::Idle,
        Self::Starting,
        Self::Recording,
        Self::Paused,
        Self::Finalizing,
        Self::Done,
        Self::Failed,
    ];
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Failed)
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Starting => "starting",
            Self::Recording => "recording",
            Self::Paused => "paused",
            Self::Finalizing => "finalizing",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }
}

/// Reason codes (design 2.1). `LimitReached` is the umbrella used by the SIMULATED provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordReason {
    Requested,
    MaxDuration,
    MaxBytes,
    DiskLow,
    LimitReached,
    SessionEnded,
    HostExit,
    SourceLost,
    SourceFailed,
    StartTimeout,
    WriterFailed,
    Crash,
}

impl RecordReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Requested => "requested",
            Self::MaxDuration => "maxDuration",
            Self::MaxBytes => "maxBytes",
            Self::DiskLow => "diskLow",
            Self::LimitReached => "limitReached",
            Self::SessionEnded => "sessionEnded",
            Self::HostExit => "hostExit",
            Self::SourceLost => "sourceLost",
            Self::SourceFailed => "sourceFailed",
            Self::StartTimeout => "startTimeout",
            Self::WriterFailed => "writerFailed",
            Self::Crash => "crash",
        }
    }
}

/// Events the machine accepts; one per trigger row of design 2.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordEvent {
    Start,
    FirstFrame,
    StartFailed(RecordReason),
    Pause,
    Resume,
    Stop,
    Limit(RecordReason),
    SessionEnded,
    SourceLost,
    WriterError,
    FinalizeOk,
    FinalizeFailed,
    Fail(RecordReason),
}

impl RecordEvent {
    pub fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::FirstFrame => "firstFrame",
            Self::StartFailed(_) => "startFailed",
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Stop => "stop",
            Self::Limit(_) => "limit",
            Self::SessionEnded => "sessionEnded",
            Self::SourceLost => "sourceLost",
            Self::WriterError => "writerError",
            Self::FinalizeOk => "finalizeOk",
            Self::FinalizeFailed => "finalizeFailed",
            Self::Fail(_) => "fail",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transition {
    pub from: RecordState,
    pub to: RecordState,
    /// `eventSeq` after this event; unchanged when `changed` is false (idempotent repeat).
    pub seq: u64,
    pub changed: bool,
}

#[derive(Debug, Clone)]
pub struct RecordMachine {
    state: RecordState,
    reason: Option<RecordReason>,
    seq: u64,
}

impl Default for RecordMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl RecordMachine {
    pub fn new() -> Self {
        Self {
            state: RecordState::Idle,
            reason: None,
            seq: 0,
        }
    }
    pub fn state(&self) -> RecordState {
        self.state
    }
    pub fn reason(&self) -> Option<RecordReason> {
        self.reason
    }
    /// Monotonic per recording; bumped by every real transition.
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// `fail(reason)` from any non-terminal state.
    pub fn fail(&mut self, reason: RecordReason) -> Result<Transition, RecordError> {
        self.apply(RecordEvent::Fail(reason))
    }

    pub fn apply(&mut self, ev: RecordEvent) -> Result<Transition, RecordError> {
        use RecordEvent as E;
        use RecordState as S;
        let from = self.state;
        // None = illegal; Some((to, reason)) = move; same-state no-op is expressed as Some((from, None)) + noop flag.
        let mut noop = false;
        let next: Option<(S, Option<RecordReason>)> = match (from, ev) {
            (S::Idle, E::Start) => Some((S::Starting, None)),
            (S::Starting, E::FirstFrame) => Some((S::Recording, None)),
            (S::Starting, E::StartFailed(r)) => Some((S::Failed, Some(r))),
            (S::Recording, E::Pause) => Some((S::Paused, None)),
            (S::Paused, E::Resume) => Some((S::Recording, None)),
            (S::Recording | S::Paused, E::Stop) => {
                Some((S::Finalizing, Some(RecordReason::Requested)))
            }
            (S::Finalizing | S::Done | S::Failed, E::Stop) => {
                noop = true;
                Some((from, None))
            }
            (S::Recording | S::Paused, E::Limit(r)) => Some((S::Finalizing, Some(r))),
            (S::Recording | S::Paused, E::SessionEnded) => {
                Some((S::Finalizing, Some(RecordReason::SessionEnded)))
            }
            (S::Starting, E::SessionEnded) => Some((S::Failed, Some(RecordReason::SessionEnded))),
            (S::Finalizing | S::Done | S::Failed, E::SessionEnded) => {
                noop = true;
                Some((from, None))
            }
            (S::Recording | S::Paused, E::SourceLost) => {
                Some((S::Finalizing, Some(RecordReason::SourceLost)))
            }
            (S::Recording | S::Paused, E::WriterError) => {
                Some((S::Finalizing, Some(RecordReason::WriterFailed)))
            }
            (S::Finalizing, E::FinalizeOk) => {
                // A writer error finalizes, then ends failed (design 2.1).
                if self.reason == Some(RecordReason::WriterFailed) {
                    Some((S::Failed, None))
                } else {
                    Some((S::Done, None))
                }
            }
            (S::Finalizing, E::FinalizeFailed) => Some((S::Failed, None)),
            (S::Idle | S::Starting | S::Recording | S::Paused | S::Finalizing, E::Fail(r)) => {
                Some((S::Failed, Some(r)))
            }
            _ => None,
        };
        let Some((to, reason)) = next else {
            return Err(RecordError::WrongState {
                state: from,
                event: ev.name(),
            });
        };
        if noop {
            return Ok(Transition {
                from,
                to: from,
                seq: self.seq,
                changed: false,
            });
        }
        self.state = to;
        if reason.is_some() {
            self.reason = reason;
        }
        self.seq += 1;
        Ok(Transition {
            from,
            to,
            seq: self.seq,
            changed: true,
        })
    }
}

// ---------------------------------------------------------------- limits

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordLimits {
    pub max_duration_s: u64,
    pub max_bytes: u64,
    pub min_free_bytes: u64,
    pub max_concurrent: u32,
}

impl Default for RecordLimits {
    fn default() -> Self {
        Self {
            max_duration_s: 3600,
            max_bytes: 4 << 30,
            min_free_bytes: 2 << 30,
            max_concurrent: 1,
        }
    }
}

/// What a session may ask for. `None` = take the host ceiling.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionLimits {
    pub max_duration_s: Option<u64>,
    pub max_bytes: Option<u64>,
    /// Stricter = higher: a session may keep more disk free than the owner's floor, never less.
    pub min_free_bytes: Option<u64>,
}

impl RecordLimits {
    /// A session may ask lower, never higher (`limitAboveCeiling`). Deviation, by intent: `min_free_bytes`
    /// is a floor, so the safe direction is higher; asking below the owner's floor is refused.
    /// `max_concurrent` is owner-only and not session-settable.
    pub fn clamp_request(&self, req: &SessionLimits) -> Result<RecordLimits, RecordError> {
        let mut out = *self;
        if let Some(v) = req.max_duration_s {
            if v > self.max_duration_s {
                return Err(RecordError::LimitAboveCeiling("maxDurationS"));
            }
            out.max_duration_s = v;
        }
        if let Some(v) = req.max_bytes {
            if v > self.max_bytes {
                return Err(RecordError::LimitAboveCeiling("maxBytes"));
            }
            out.max_bytes = v;
        }
        if let Some(v) = req.min_free_bytes {
            if v < self.min_free_bytes {
                return Err(RecordError::LimitAboveCeiling("minFreeBytes"));
            }
            out.min_free_bytes = v;
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------- spec, handle, outcome, trait

/// Whether the cursor is burned into the video pixels, sampled as a separate pointer track, or both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CursorMode {
    /// Cursor in the video pixels only; no pointer track (default).
    #[default]
    Embedded,
    /// Clean video pixels; the cursor is drawn from the pointer track at export.
    Separate,
    /// Cursor stays in the video pixels and a pointer track is also written (drives auto zoom).
    Both,
}

impl CursorMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Embedded => "embedded",
            Self::Separate => "separate",
            Self::Both => "both",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "embedded" => Some(Self::Embedded),
            "separate" => Some(Self::Separate),
            "both" => Some(Self::Both),
            _ => None,
        }
    }
}

/// Where a separate pointer track comes from: the real pointer, sampled by the recorder (default), or the agent's
/// actions, forwarded by the host (`virtual`: the real pointer is never sampled; needs `CursorMode::Separate`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PointerSource {
    #[default]
    Sampled,
    Virtual,
}

impl PointerSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sampled => "sampled",
            Self::Virtual => "virtual",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "sampled" => Some(Self::Sampled),
            "virtual" => Some(Self::Virtual),
            _ => None,
        }
    }
}

/// One successful agent action forwarded into a `PointerSource::Virtual` recording. Locations only, in global
/// display points (top-left origin): never text, keys or modifiers. The recorder turns it into an eased path
/// (travel, then down/up, drag points) and refuses it whole when a location lies outside the recorded target.
#[derive(Debug, Clone, PartialEq)]
pub struct VirtualPointerAction {
    /// `move` | `click` | `drag` | `scroll`.
    pub op: &'static str,
    pub at: [f64; 2],
    /// Drag end.
    pub to: Option<[f64; 2]>,
    /// `left` | `right`.
    pub button: &'static str,
    /// 1, or 2 for a double click.
    pub count: u32,
}

impl VirtualPointerAction {
    /// The line-protocol body sent to the recorder (`pointer` command).
    pub fn to_json(&self) -> serde_json::Value {
        let mut v = serde_json::json!({"op": self.op, "x": self.at[0], "y": self.at[1],
            "button": self.button, "count": self.count});
        if let Some([x, y]) = self.to {
            v["toX"] = serde_json::json!(x);
            v["toY"] = serde_json::json!(y);
        }
        v
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordSpec {
    pub recording_id: Option<String>,
    pub target_id: String,
    /// `display` or `window` (the approved target's kind; empty when there is no video).
    pub target_kind: String,
    pub video: bool,
    pub system_audio: bool,
    pub mic: bool,
    /// Cursor handling for this recording; `Embedded` is the default and matches legacy behaviour.
    pub cursor: CursorMode,
    /// Source of the pointer track; `Virtual` only with `CursorMode::Separate`.
    pub pointer: PointerSource,
    pub limits: RecordLimits,
    pub output_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecorderHandle {
    pub id: String,
    /// The `<id>.partial` directory while recording.
    pub partial_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordOutcome {
    pub id: String,
    pub state: RecordState,
    pub reason: Option<RecordReason>,
    pub duration_ms: u64,
    /// `<id>.rec` on success; the leftover `.partial` otherwise.
    pub dir: PathBuf,
}

/// A recorder backend. REAL = helper process (later slices); SIMULATED = [`SyntheticRecorder`].
/// The host has exactly one caller of `start` (the `record.start` dispatch arm), enforced in R2.
pub trait RecorderProvider: Send {
    fn start(&mut self, spec: RecordSpec) -> Result<RecorderHandle, RecordError>;
    fn pause(&mut self, h: &RecorderHandle) -> Result<(), RecordError>;
    fn resume(&mut self, h: &RecorderHandle) -> Result<(), RecordError>;
    fn stop(&mut self, h: &RecorderHandle) -> Result<RecordOutcome, RecordError>;
    /// Like [`Self::stop`], supplying the finalization reason so providers can write it into
    /// `manifest.json` before atomically publishing `<id>.rec`. Legacy providers inherit [`Self::stop`].
    fn stop_with_reason(
        &mut self,
        h: &RecorderHandle,
        _reason: RecordReason,
    ) -> Result<RecordOutcome, RecordError> {
        self.stop(h)
    }
    fn state(&mut self, h: &RecorderHandle) -> RecordState;
    /// Write one agent action into a `PointerSource::Virtual` recording; returns the samples written (0 while paused).
    fn virtual_pointer(
        &mut self,
        _h: &RecorderHandle,
        _a: &VirtualPointerAction,
    ) -> Result<u32, RecordError> {
        Err(RecordError::Unsupported)
    }
}

/// Per-job handle for a concurrent recording backend (no shared lock held across IPC/disk work).
pub trait RecordJobHandle: Send + Sync {
    fn pause(&self) -> Result<(), RecordError>;
    fn resume(&self) -> Result<(), RecordError>;
    fn stop(&self) -> Result<RecordOutcome, RecordError>;
    /// See [`RecorderProvider::stop_with_reason`].
    fn stop_with_reason(&self, _reason: RecordReason) -> Result<RecordOutcome, RecordError> {
        self.stop()
    }
    fn state(&self) -> RecordState;
    /// See [`RecorderProvider::virtual_pointer`].
    fn virtual_pointer(&self, _a: &VirtualPointerAction) -> Result<u32, RecordError> {
        Err(RecordError::Unsupported)
    }
}

/// Concurrent recording provider factory/worker endpoint. Only `RecordHost::start_recording` invokes `begin`.
pub trait ConcurrentRecordBackend: Send + Sync {
    fn max_concurrency(&self) -> u32 {
        1
    }
    fn begin(
        &self,
        spec: RecordSpec,
    ) -> Result<(String, PathBuf, Arc<dyn RecordJobHandle>), RecordError>;
}

// ---------------------------------------------------------------- indicator

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndicatorEvent {
    Start,
    Pause,
    Resume,
    Stopping,
    Ended,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndicatorUpdate {
    pub recording_id: String,
    pub owner: String,
    pub event: IndicatorEvent,
    pub seq: u64,
    pub video: bool,
    pub system_audio: bool,
    pub mic: bool,
}

pub type IndicatorHook = Arc<dyn Fn(IndicatorEvent) + Send + Sync>;
pub type IndicatorDetailHook = Arc<dyn Fn(&IndicatorUpdate) + Send + Sync>;

/// Fail closed: a panic in the hook becomes `Err(IndicatorFailed)`; the caller must stop the recording.
pub fn emit_indicator(hook: &IndicatorHook, ev: IndicatorEvent) -> Result<(), RecordError> {
    catch_unwind(AssertUnwindSafe(|| hook(ev))).map_err(|_| RecordError::IndicatorFailed)
}

/// Fail closed detailed indicator emission carrying `recording_id`, owner, tracks, and `seq`.
pub fn emit_indicator_detail(
    hook: &IndicatorDetailHook,
    update: &IndicatorUpdate,
) -> Result<(), RecordError> {
    catch_unwind(AssertUnwindSafe(|| hook(update))).map_err(|_| RecordError::IndicatorFailed)
}

/// `emit_indicator`, and on failure stop the recording before returning the error.
pub fn emit_indicator_or_stop(
    hook: &IndicatorHook,
    ev: IndicatorEvent,
    provider: &mut dyn RecorderProvider,
    h: &RecorderHandle,
) -> Result<(), RecordError> {
    match emit_indicator(hook, ev) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = provider.stop(h);
            Err(e)
        }
    }
}

// ---------------------------------------------------------------- file layout

pub fn partial_dir(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.partial"))
}

pub fn final_dir(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.rec"))
}

/// One atomic `rename(2)`: the final directory either does not exist or is complete. Refuses to
/// replace an existing final directory.
pub fn finalize_rename(partial: &Path, final_: &Path) -> Result<(), RecordError> {
    if std::fs::symlink_metadata(final_).is_ok() {
        return Err(RecordError::Io("final exists".into()));
    }
    std::fs::rename(partial, final_)?;
    Ok(())
}

#[cfg(unix)]
unsafe extern "C" {
    fn geteuid() -> u32;
}

/// Plain directory, not a symlink, owned by the current uid, mode 0700 (no group/other bits).
#[cfg(unix)]
pub fn secure_dir_check(dir: &Path) -> Result<(), RecordError> {
    use std::os::unix::fs::MetadataExt;
    let md = std::fs::symlink_metadata(dir)?;
    if md.file_type().is_symlink() {
        return Err(RecordError::InsecureDir("symlink"));
    }
    if !md.is_dir() {
        return Err(RecordError::InsecureDir("notDirectory"));
    }
    // SAFETY: geteuid has no preconditions and cannot fail.
    if md.uid() != unsafe { geteuid() } {
        return Err(RecordError::InsecureDir("notOwner"));
    }
    if md.mode() & 0o077 != 0 {
        return Err(RecordError::InsecureDir("mode"));
    }
    Ok(())
}

/// Not implemented off unix; says so instead of pretending.
#[cfg(not(unix))]
pub fn secure_dir_check(_dir: &Path) -> Result<(), RecordError> {
    Err(RecordError::Unsupported)
}

/// Leftover `*.partial` entries, sorted. NEVER deletes or renames anything.
pub fn list_recoverable(dir: &Path) -> Result<Vec<PathBuf>, RecordError> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir)? {
        let p = e?.path();
        if p.extension().is_some_and(|x| x == "partial") {
            out.push(p);
        }
    }
    out.sort();
    Ok(out)
}

// ---------------------------------------------------------------- SIMULATED provider

/// Injectable clock (milliseconds) so tests control pause arithmetic.
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> u64;
}

#[derive(Debug, Default)]
pub struct SystemClock;
impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }
}

/// Manually advanced clock.
#[derive(Debug, Default, Clone)]
pub struct FakeClock(pub Arc<AtomicU64>);
impl FakeClock {
    pub fn advance(&self, ms: u64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}
impl Clock for FakeClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct Live {
    spec: RecordSpec,
    handle: RecorderHandle,
    machine: RecordMachine,
    started_ms: u64,
    pause_started: Option<u64>,
    paused_total: u64,
    pauses: Vec<(u64, u64)>,
    outcome: Option<RecordOutcome>,
}

/// SIMULATED recorder: placeholder bytes, a tiny valid manifest, one recording at a time.
pub struct SyntheticRecorder {
    clock: Arc<dyn Clock>,
    next: u64,
    live: Option<Live>,
    pub fail_next_start: bool,
    pub fail_finalize: bool,
}

impl SyntheticRecorder {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            next: 1,
            live: None,
            fail_next_start: false,
            fail_finalize: false,
        }
    }

    fn media_ms(l: &Live, now: u64) -> u64 {
        let open_pause = l.pause_started.map(|p| now.saturating_sub(p)).unwrap_or(0);
        now.saturating_sub(l.started_ms)
            .saturating_sub(l.paused_total)
            .saturating_sub(open_pause)
    }

    /// Simulated crash: the recording ends `failed`/`crash`, leaving a recoverable `.partial`
    /// (manifest says recovered, not complete). Nothing is renamed or deleted.
    pub fn inject_crash(&mut self) {
        let now = self.clock.now_ms();
        if let Some(l) = self.live.as_mut() {
            if l.machine.state().is_terminal() {
                return;
            }
            let dur = Self::media_ms(l, now);
            let _ = l.machine.fail(RecordReason::Crash);
            let _ = write_manifest(
                &l.handle,
                &l.spec,
                &l.machine,
                dur,
                l.paused_total,
                &l.pauses,
                false,
            );
            l.outcome = Some(RecordOutcome {
                id: l.handle.id.clone(),
                state: RecordState::Failed,
                reason: Some(RecordReason::Crash),
                duration_ms: dur,
                dir: l.handle.partial_dir.clone(),
            });
        }
    }

    /// Apply the duration limit when it has been reached (media time, paused time excluded).
    fn poll(&mut self) {
        let now = self.clock.now_ms();
        let hit = match self.live.as_ref() {
            Some(l)
                if matches!(
                    l.machine.state(),
                    RecordState::Recording | RecordState::Paused
                ) =>
            {
                let lim = l.spec.limits.max_duration_s.saturating_mul(1000);
                lim > 0 && Self::media_ms(l, now) >= lim
            }
            _ => false,
        };
        if hit {
            let _ = self.finish(RecordEvent::Limit(RecordReason::LimitReached));
        }
    }

    /// Move to finalizing via `ev`, then finalize (atomic rename) and settle done/failed.
    fn finish(&mut self, ev: RecordEvent) -> Result<RecordOutcome, RecordError> {
        let now = self.clock.now_ms();
        let fail_finalize = self.fail_finalize;
        let l = self.live.as_mut().ok_or(RecordError::WrongState {
            state: RecordState::Idle,
            event: "stop",
        })?;
        if let Some(o) = &l.outcome {
            // Idempotent: still validate through the machine (no-op for terminal).
            l.machine.apply(ev)?;
            return Ok(o.clone());
        }
        // A limit can only fire while the limit event is legal; an open pause counts as ended now.
        if let Some(p) = l.pause_started.take() {
            l.paused_total += now.saturating_sub(p);
            l.pauses.push((p, now));
        }
        let dur = now
            .saturating_sub(l.started_ms)
            .saturating_sub(l.paused_total);
        l.machine.apply(ev)?;
        let reason = l.machine.reason();
        let id = l.handle.id.clone();
        let (final_path, st) = if fail_finalize {
            l.machine.apply(RecordEvent::FinalizeFailed)?;
            (l.handle.partial_dir.clone(), RecordState::Failed)
        } else {
            write_manifest(
                &l.handle,
                &l.spec,
                &l.machine,
                dur,
                l.paused_total,
                &l.pauses,
                true,
            )?;
            let fin = final_dir(&l.spec.output_dir, &id);
            finalize_rename(&l.handle.partial_dir, &fin)?;
            let t = l.machine.apply(RecordEvent::FinalizeOk)?;
            (fin, t.to)
        };
        let out = RecordOutcome {
            id,
            state: st,
            reason,
            duration_ms: dur,
            dir: final_path,
        };
        l.outcome = Some(out.clone());
        Ok(out)
    }

    fn live_for(&mut self, h: &RecorderHandle) -> Result<&mut Live, RecordError> {
        match self.live.as_mut() {
            Some(l) if l.handle.id == h.id => Ok(l),
            _ => Err(RecordError::WrongState {
                state: RecordState::Idle,
                event: "unknownHandle",
            }),
        }
    }
}

fn write_manifest(
    h: &RecorderHandle,
    spec: &RecordSpec,
    m: &RecordMachine,
    dur_ms: u64,
    paused_ms: u64,
    pauses: &[(u64, u64)],
    complete: bool,
) -> Result<(), RecordError> {
    use serde_json::json;
    let mut tracks = vec![];
    if spec.video {
        tracks.push(json!({"id":"video","kind":"video","file":"video.mp4","codec":"h264"}));
    }
    if spec.system_audio {
        tracks.push(json!({"id":"system-audio","kind":"audio","file":"video.mp4","codec":"aac"}));
    }
    if spec.mic {
        tracks.push(json!({"id":"mic","kind":"audio","file":"mic.m4a","codec":"aac"}));
    }
    let state = if complete { "done" } else { m.state().as_str() };
    let mut v = json!({
        "schema": "monio.recording", "version": 1, "recordingId": h.id,
        "complete": complete, "recovered": !complete && m.state() == RecordState::Failed,
        "state": state,
        "createdAt": "1970-01-01T00:00:00Z",
        "durationSec": dur_ms as f64 / 1000.0, "pausedSec": paused_ms as f64 / 1000.0,
        "segments": pauses.iter().map(|(a, b)| json!({"hostStartNs": (a * 1_000_000).to_string(), "hostEndNs": (b * 1_000_000).to_string(), "mediaStartSec": 0.0, "mediaEndSec": 0.0})).collect::<Vec<_>>(),
        "tracks": tracks,
        "limits": {"maxDurationSec": spec.limits.max_duration_s, "maxBytes": spec.limits.max_bytes},
        "producer": {"monio": "SIMULATED"},
        "extensions": {"simulated": true},
    });
    if let Some(r) = m.reason() {
        v["reason"] = json!(r.as_str());
    }
    let tmp = h.partial_dir.join("manifest.json.tmp");
    std::fs::write(
        &tmp,
        serde_json::to_vec_pretty(&v).map_err(|e| RecordError::Io(e.to_string()))?,
    )?;
    std::fs::rename(&tmp, h.partial_dir.join("manifest.json"))?;
    Ok(())
}

impl RecorderProvider for SyntheticRecorder {
    fn start(&mut self, spec: RecordSpec) -> Result<RecorderHandle, RecordError> {
        if let Some(l) = &self.live
            && !l.machine.state().is_terminal()
        {
            return Err(RecordError::WrongState {
                state: l.machine.state(),
                event: "start",
            });
        }
        // Random, not the counter: a restarted host must never mint the id (and `<id>.partial` dir) of a
        // recording an earlier host process left in the same directory.
        let id = crate::protocol::random_hex(8);
        self.next += 1;
        let handle = RecorderHandle {
            partial_dir: partial_dir(&spec.output_dir, &id),
            id,
        };
        let mut machine = RecordMachine::new();
        machine.apply(RecordEvent::Start)?;
        std::fs::create_dir(&handle.partial_dir)?;
        if self.fail_next_start {
            self.fail_next_start = false;
            machine.apply(RecordEvent::StartFailed(RecordReason::SourceFailed))?;
            self.live = None;
            return Err(RecordError::SourceFailed);
        }
        if spec.video || spec.system_audio {
            std::fs::write(
                handle.partial_dir.join("video.mp4"),
                b"SIMULATED placeholder, not media\n",
            )?;
        }
        if spec.mic {
            std::fs::write(
                handle.partial_dir.join("mic.m4a"),
                b"SIMULATED placeholder, not media\n",
            )?;
        }
        machine.apply(RecordEvent::FirstFrame)?;
        let now = self.clock.now_ms();
        write_manifest(&handle, &spec, &machine, 0, 0, &[], false)?;
        self.live = Some(Live {
            spec,
            handle: handle.clone(),
            machine,
            started_ms: now,
            pause_started: None,
            paused_total: 0,
            pauses: vec![],
            outcome: None,
        });
        Ok(handle)
    }

    fn pause(&mut self, h: &RecorderHandle) -> Result<(), RecordError> {
        self.poll();
        let now = self.clock.now_ms();
        let l = self.live_for(h)?;
        l.machine.apply(RecordEvent::Pause)?;
        l.pause_started = Some(now);
        Ok(())
    }

    fn resume(&mut self, h: &RecorderHandle) -> Result<(), RecordError> {
        self.poll();
        let now = self.clock.now_ms();
        let l = self.live_for(h)?;
        l.machine.apply(RecordEvent::Resume)?;
        if let Some(p) = l.pause_started.take() {
            l.paused_total += now.saturating_sub(p);
            l.pauses.push((p, now));
        }
        Ok(())
    }

    fn stop(&mut self, h: &RecorderHandle) -> Result<RecordOutcome, RecordError> {
        self.stop_with_reason(h, RecordReason::Requested)
    }

    fn stop_with_reason(
        &mut self,
        h: &RecorderHandle,
        reason: RecordReason,
    ) -> Result<RecordOutcome, RecordError> {
        self.poll();
        let ev = if self.live_for(h)?.outcome.is_some() {
            // Keep terminal/idempotent stop calls no-ops through RecordMachine.
            RecordEvent::Stop
        } else {
            match reason {
                RecordReason::Requested => RecordEvent::Stop,
                RecordReason::SessionEnded => RecordEvent::SessionEnded,
                RecordReason::SourceLost => RecordEvent::SourceLost,
                RecordReason::WriterFailed => RecordEvent::WriterError,
                other => RecordEvent::Limit(other),
            }
        };
        self.finish(ev)
    }

    fn state(&mut self, h: &RecorderHandle) -> RecordState {
        self.poll();
        match self.live_for(h) {
            Ok(l) => l.machine.state(),
            Err(_) => RecordState::Idle,
        }
    }

    /// SIMULATED: appends the action as one JSON line to `virtual-pointer.jsonl` in the recording directory (no
    /// geometry, no easing; the real recorder writes the eased track). Paused writes nothing.
    fn virtual_pointer(
        &mut self,
        h: &RecorderHandle,
        a: &VirtualPointerAction,
    ) -> Result<u32, RecordError> {
        self.poll();
        let l = self.live_for(h)?;
        if l.spec.pointer != PointerSource::Virtual {
            return Err(RecordError::NotVirtual);
        }
        match l.machine.state() {
            RecordState::Recording => {}
            RecordState::Paused => return Ok(0),
            st => {
                return Err(RecordError::WrongState {
                    state: st,
                    event: "pointer",
                });
            }
        }
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(l.handle.partial_dir.join("virtual-pointer.jsonl"))?;
        let mut line = a.to_json().to_string();
        line.push('\n');
        f.write_all(line.as_bytes())?;
        Ok(1)
    }
}

impl fmt::Debug for SyntheticRecorder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyntheticRecorder")
            .field("next", &self.next)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use RecordEvent as E;
    use RecordState as S;

    const R: RecordReason = RecordReason::Requested;

    fn all_events() -> Vec<RecordEvent> {
        vec![
            E::Start,
            E::FirstFrame,
            E::StartFailed(R),
            E::Pause,
            E::Resume,
            E::Stop,
            E::Limit(RecordReason::MaxDuration),
            E::SessionEnded,
            E::SourceLost,
            E::WriterError,
            E::FinalizeOk,
            E::FinalizeFailed,
            E::Fail(RecordReason::SourceFailed),
        ]
    }

    /// Independent statement of design 2.1: Some(next) for legal moves (incl. idempotent no-ops).
    fn expected(s: S, e: RecordEvent) -> Option<S> {
        match (s, e) {
            (S::Idle, E::Start) => Some(S::Starting),
            (S::Starting, E::FirstFrame) => Some(S::Recording),
            (S::Starting, E::StartFailed(_)) => Some(S::Failed),
            (S::Recording, E::Pause) => Some(S::Paused),
            (S::Paused, E::Resume) => Some(S::Recording),
            (
                S::Recording | S::Paused,
                E::Stop | E::Limit(_) | E::SessionEnded | E::SourceLost | E::WriterError,
            ) => Some(S::Finalizing),
            (S::Finalizing | S::Done | S::Failed, E::Stop | E::SessionEnded) => Some(s),
            (S::Starting, E::SessionEnded) => Some(S::Failed),
            (S::Finalizing, E::FinalizeOk) => Some(S::Done),
            (S::Finalizing, E::FinalizeFailed) => Some(S::Failed),
            (S::Idle | S::Starting | S::Recording | S::Paused | S::Finalizing, E::Fail(_)) => {
                Some(S::Failed)
            }
            _ => None,
        }
    }

    /// Drive a fresh machine into `s`.
    fn machine_in(s: S) -> RecordMachine {
        let mut m = RecordMachine::new();
        let path: &[RecordEvent] = match s {
            S::Idle => &[],
            S::Starting => &[E::Start],
            S::Recording => &[E::Start, E::FirstFrame],
            S::Paused => &[E::Start, E::FirstFrame, E::Pause],
            S::Finalizing => &[E::Start, E::FirstFrame, E::Stop],
            S::Done => &[E::Start, E::FirstFrame, E::Stop, E::FinalizeOk],
            S::Failed => &[E::Start, E::StartFailed(R)],
        };
        for e in path {
            m.apply(*e).unwrap();
        }
        assert_eq!(m.state(), s);
        m
    }

    #[test]
    fn transition_table_every_state_and_event() {
        let mut legal = 0;
        for s in S::ALL {
            for e in all_events() {
                let mut m = machine_in(s);
                let seq0 = m.seq();
                let r = m.apply(e);
                match expected(s, e) {
                    Some(to) => {
                        let t = r.unwrap_or_else(|x| panic!("{s:?} {e:?} should be legal: {x}"));
                        assert_eq!((t.from, t.to), (s, to), "{s:?} {e:?}");
                        assert_eq!(m.state(), to);
                        assert_eq!(
                            t.changed,
                            to != s || !matches!(e, E::Stop | E::SessionEnded),
                            "{s:?} {e:?}"
                        );
                        legal += 1;
                    }
                    None => {
                        let err = r.expect_err(&format!("{s:?} {e:?} must be illegal"));
                        assert_eq!(
                            err,
                            RecordError::WrongState {
                                state: s,
                                event: e.name()
                            }
                        );
                        assert_eq!(m.state(), s, "illegal event must not move the machine");
                        assert_eq!(m.seq(), seq0, "illegal event must not bump seq");
                    }
                }
            }
        }
        assert!(legal >= 25, "table too small: {legal}");
    }

    #[test]
    fn illegal_transition_is_typed_conflict_wrong_state() {
        let mut m = RecordMachine::new();
        let e = m.apply(E::Pause).unwrap_err();
        assert_eq!(e.code(), "conflict");
        assert_eq!(e.reason(), "wrongState");
    }

    #[test]
    fn event_seq_strictly_increases() {
        let mut m = RecordMachine::new();
        let mut last = m.seq();
        for e in [
            E::Start,
            E::FirstFrame,
            E::Pause,
            E::Resume,
            E::Stop,
            E::FinalizeOk,
        ] {
            let t = m.apply(e).unwrap();
            assert!(t.seq > last, "{e:?}");
            last = t.seq;
        }
        assert_eq!(last, 6);
    }

    #[test]
    fn stop_is_idempotent_and_does_not_bump_seq() {
        let mut m = machine_in(S::Recording);
        let t1 = m.apply(E::Stop).unwrap();
        assert!(t1.changed);
        let t2 = m.apply(E::Stop).unwrap();
        assert!(!t2.changed);
        assert_eq!(t2.seq, t1.seq);
        assert_eq!(m.state(), S::Finalizing);
        m.apply(E::FinalizeOk).unwrap();
        let t3 = m.apply(E::Stop).unwrap();
        assert!(!t3.changed);
        assert_eq!(m.state(), S::Done);
    }

    #[test]
    fn stop_in_idle_is_wrong_state() {
        assert!(RecordMachine::new().apply(E::Stop).is_err());
    }

    #[test]
    fn writer_error_finalizes_then_fails() {
        let mut m = machine_in(S::Recording);
        m.apply(E::WriterError).unwrap();
        assert_eq!(m.state(), S::Finalizing);
        m.apply(E::FinalizeOk).unwrap();
        assert_eq!(m.state(), S::Failed);
        assert_eq!(m.reason(), Some(RecordReason::WriterFailed));
    }

    #[test]
    fn fail_works_from_every_non_terminal_state_and_not_terminal() {
        for s in S::ALL {
            let mut m = machine_in(s);
            let r = m.fail(RecordReason::SourceFailed);
            if s.is_terminal() {
                assert!(r.is_err(), "{s:?}");
            } else {
                assert_eq!(r.unwrap().to, S::Failed, "{s:?}");
                assert_eq!(m.reason(), Some(RecordReason::SourceFailed));
            }
        }
    }

    #[test]
    fn reasons_are_kept_on_limit_and_session_end() {
        let mut m = machine_in(S::Paused);
        m.apply(E::Limit(RecordReason::DiskLow)).unwrap();
        assert_eq!(m.reason(), Some(RecordReason::DiskLow));
        assert_eq!(RecordReason::DiskLow.as_str(), "diskLow");
        let mut m = machine_in(S::Starting);
        m.apply(E::SessionEnded).unwrap();
        assert_eq!(
            (m.state(), m.reason()),
            (S::Failed, Some(RecordReason::SessionEnded))
        );
    }

    // ------------------------------------------------------------ limits

    fn ceiling() -> RecordLimits {
        RecordLimits {
            max_duration_s: 100,
            max_bytes: 1000,
            min_free_bytes: 500,
            max_concurrent: 1,
        }
    }

    #[test]
    fn clamp_equal_and_lower_ok() {
        let c = ceiling();
        let eq = SessionLimits {
            max_duration_s: Some(100),
            max_bytes: Some(1000),
            min_free_bytes: Some(500),
        };
        assert_eq!(c.clamp_request(&eq).unwrap(), c);
        let low = SessionLimits {
            max_duration_s: Some(10),
            max_bytes: Some(1),
            min_free_bytes: None,
        };
        let got = c.clamp_request(&low).unwrap();
        assert_eq!(
            (got.max_duration_s, got.max_bytes, got.min_free_bytes),
            (10, 1, 500)
        );
    }

    #[test]
    fn clamp_none_takes_the_ceiling() {
        assert_eq!(
            ceiling().clamp_request(&SessionLimits::default()).unwrap(),
            ceiling()
        );
    }

    #[test]
    fn clamp_higher_is_refused() {
        let c = ceiling();
        for req in [
            SessionLimits {
                max_duration_s: Some(101),
                ..Default::default()
            },
            SessionLimits {
                max_bytes: Some(1001),
                ..Default::default()
            },
        ] {
            let e = c.clamp_request(&req).unwrap_err();
            assert!(matches!(e, RecordError::LimitAboveCeiling(_)));
            assert_eq!((e.code(), e.reason()), ("badRequest", "limitAboveCeiling"));
        }
    }

    #[test]
    fn clamp_min_free_below_owner_floor_is_refused_above_is_ok() {
        let c = ceiling();
        assert!(
            c.clamp_request(&SessionLimits {
                min_free_bytes: Some(499),
                ..Default::default()
            })
            .is_err()
        );
        assert_eq!(
            c.clamp_request(&SessionLimits {
                min_free_bytes: Some(900),
                ..Default::default()
            })
            .unwrap()
            .min_free_bytes,
            900
        );
    }

    #[test]
    fn default_limits_match_design() {
        let d = RecordLimits::default();
        assert_eq!(
            (
                d.max_duration_s,
                d.max_bytes,
                d.min_free_bytes,
                d.max_concurrent
            ),
            (3600, 4 << 30, 2 << 30, 1)
        );
    }

    #[test]
    fn cursor_mode_names_round_trip_and_default_is_embedded() {
        assert_eq!(CursorMode::default(), CursorMode::Embedded);
        for m in [CursorMode::Embedded, CursorMode::Separate, CursorMode::Both] {
            assert_eq!(CursorMode::parse(m.as_str()), Some(m), "{m:?}");
        }
        for s in ["", "Embedded", "hidden", "all"] {
            assert_eq!(CursorMode::parse(s), None, "{s:?}");
        }
    }

    // ------------------------------------------------------------ fs helpers

    static N: AtomicU64 = AtomicU64::new(0);

    fn tmp() -> PathBuf {
        let base = std::env::var_os("TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let p = base.join(format!(
            "monio-rec-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&p).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        p
    }

    fn spec(dir: &Path, secs: u64) -> RecordSpec {
        RecordSpec {
            recording_id: None,
            target_id: "t1".into(),
            target_kind: "window".into(),
            video: true,
            system_audio: true,
            mic: false,
            cursor: CursorMode::Embedded,
            pointer: PointerSource::Sampled,
            limits: RecordLimits {
                max_duration_s: secs,
                ..Default::default()
            },
            output_dir: dir.to_path_buf(),
        }
    }

    fn synth() -> (SyntheticRecorder, FakeClock) {
        let c = FakeClock::default();
        (SyntheticRecorder::new(Arc::new(c.clone())), c)
    }

    #[test]
    fn partial_and_final_names() {
        let d = Path::new("/x");
        assert_eq!(partial_dir(d, "ab"), Path::new("/x/ab.partial"));
        assert_eq!(final_dir(d, "ab"), Path::new("/x/ab.rec"));
    }

    #[test]
    fn rename_is_atomic_final_never_half_written() {
        let d = tmp();
        let p = partial_dir(&d, "r1");
        let f = final_dir(&d, "r1");
        std::fs::create_dir(&p).unwrap();
        std::fs::write(p.join("manifest.json"), b"{}").unwrap();
        std::fs::write(p.join("video.mp4"), b"x").unwrap();
        assert!(!f.exists(), "final must not exist before the rename");
        finalize_rename(&p, &f).unwrap();
        assert!(!p.exists());
        assert!(f.join("manifest.json").is_file() && f.join("video.mp4").is_file());
    }

    #[test]
    fn rename_refuses_existing_final() {
        let d = tmp();
        let p = partial_dir(&d, "r2");
        let f = final_dir(&d, "r2");
        std::fs::create_dir(&p).unwrap();
        std::fs::create_dir(&f).unwrap();
        assert!(finalize_rename(&p, &f).is_err());
        assert!(p.exists(), "the partial must survive a refused rename");
    }

    #[test]
    fn list_recoverable_returns_partials_and_never_deletes() {
        let d = tmp();
        let p = partial_dir(&d, "left");
        std::fs::create_dir(&p).unwrap();
        std::fs::write(p.join("video.mp4"), b"frag").unwrap();
        std::fs::create_dir(final_dir(&d, "ok")).unwrap();
        let got = list_recoverable(&d).unwrap();
        assert_eq!(got, vec![p.clone()]);
        let _ = list_recoverable(&d).unwrap();
        assert!(
            p.join("video.mp4").is_file(),
            "list_recoverable must never delete"
        );
        assert!(final_dir(&d, "ok").is_dir());
    }

    #[test]
    fn list_recoverable_empty_dir() {
        assert!(list_recoverable(&tmp()).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn secure_dir_accepts_private_dir() {
        assert_eq!(secure_dir_check(&tmp()), Ok(()));
    }

    #[cfg(unix)]
    #[test]
    fn secure_dir_rejects_symlink_group_writable_and_file() {
        use std::os::unix::fs::PermissionsExt;
        let d = tmp();
        let link = d.join("link");
        std::os::unix::fs::symlink(&d, &link).unwrap();
        assert_eq!(
            secure_dir_check(&link),
            Err(RecordError::InsecureDir("symlink"))
        );

        let g = d.join("g");
        std::fs::create_dir(&g).unwrap();
        std::fs::set_permissions(&g, std::fs::Permissions::from_mode(0o770)).unwrap();
        assert_eq!(secure_dir_check(&g), Err(RecordError::InsecureDir("mode")));
        let w = d.join("w");
        std::fs::create_dir(&w).unwrap();
        std::fs::set_permissions(&w, std::fs::Permissions::from_mode(0o702)).unwrap();
        assert_eq!(secure_dir_check(&w), Err(RecordError::InsecureDir("mode")));

        let f = d.join("file");
        std::fs::write(&f, b"x").unwrap();
        assert_eq!(
            secure_dir_check(&f),
            Err(RecordError::InsecureDir("notDirectory"))
        );
        assert!(secure_dir_check(&d.join("missing")).is_err());
    }

    #[cfg(not(unix))]
    #[test]
    fn secure_dir_unsupported_off_unix() {
        assert_eq!(secure_dir_check(&tmp()), Err(RecordError::Unsupported));
    }

    // ------------------------------------------------------------ indicator

    #[test]
    fn indicator_ok_passes_events() {
        let seen = Arc::new(std::sync::Mutex::new(vec![]));
        let s2 = seen.clone();
        let hook: IndicatorHook = Arc::new(move |e| s2.lock().unwrap().push(e));
        emit_indicator(&hook, IndicatorEvent::Start).unwrap();
        emit_indicator(&hook, IndicatorEvent::Ended).unwrap();
        assert_eq!(
            *seen.lock().unwrap(),
            vec![IndicatorEvent::Start, IndicatorEvent::Ended]
        );
    }

    #[test]
    fn indicator_panic_is_indicator_failed() {
        let hook: IndicatorHook = Arc::new(|_| panic!("boom"));
        assert_eq!(
            emit_indicator(&hook, IndicatorEvent::Start),
            Err(RecordError::IndicatorFailed)
        );
    }

    #[test]
    fn indicator_panic_stops_the_recorder() {
        let d = tmp();
        let (mut r, _c) = synth();
        let h = r.start(spec(&d, 100)).unwrap();
        assert_eq!(r.state(&h), S::Recording);
        let hook: IndicatorHook = Arc::new(|_| panic!("boom"));
        let e = emit_indicator_or_stop(&hook, IndicatorEvent::Pause, &mut r, &h).unwrap_err();
        assert_eq!(e, RecordError::IndicatorFailed);
        assert_eq!(
            r.state(&h),
            S::Done,
            "recorder must be stopped (fail closed)"
        );
        assert!(final_dir(&d, &h.id).join("manifest.json").is_file());
    }

    // ------------------------------------------------------------ synthetic recorder

    fn manifest_of(dir: &Path) -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(dir.join("manifest.json")).unwrap()).unwrap()
    }

    #[test]
    fn pointer_source_parses_and_virtual_actions_are_lines() {
        assert_eq!(
            PointerSource::parse("virtual"),
            Some(PointerSource::Virtual)
        );
        assert_eq!(
            PointerSource::parse("sampled"),
            Some(PointerSource::Sampled)
        );
        assert_eq!(PointerSource::parse("mouse"), None);
        assert_eq!(PointerSource::default(), PointerSource::Sampled);
        let d = tmp();
        let (mut r, _c) = synth();
        let click = VirtualPointerAction {
            op: "click",
            at: [10.0, 20.0],
            to: None,
            button: "left",
            count: 1,
        };
        let h = r.start(spec(&d, 100)).unwrap();
        assert_eq!(
            r.virtual_pointer(&h, &click),
            Err(RecordError::NotVirtual),
            "a sampled recording takes no virtual actions"
        );
        assert_eq!(RecordError::NotVirtual.reason(), "noVirtualPointer");
        r.stop(&h).unwrap();
        let mut sp = spec(&d, 100);
        sp.pointer = PointerSource::Virtual;
        let h2 = r.start(sp).unwrap();
        assert_eq!(r.virtual_pointer(&h2, &click), Ok(1));
        let drag = VirtualPointerAction {
            op: "drag",
            at: [1.0, 2.0],
            to: Some([3.0, 4.0]),
            button: "left",
            count: 1,
        };
        assert_eq!(r.virtual_pointer(&h2, &drag), Ok(1));
        r.pause(&h2).unwrap();
        assert_eq!(
            r.virtual_pointer(&h2, &click),
            Ok(0),
            "paused: nothing written"
        );
        let lines =
            std::fs::read_to_string(partial_dir(&d, &h2.id).join("virtual-pointer.jsonl")).unwrap();
        let v: Vec<serde_json::Value> = lines
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(
            v,
            [
                serde_json::json!({"op": "click", "x": 10.0, "y": 20.0, "button": "left", "count": 1}),
                serde_json::json!({"op": "drag", "x": 1.0, "y": 2.0, "toX": 3.0, "toY": 4.0, "button": "left", "count": 1}),
            ]
        );
    }

    #[test]
    fn synthetic_happy_path_writes_valid_final_dir() {
        let d = tmp();
        let (mut r, c) = synth();
        let h = r.start(spec(&d, 100)).unwrap();
        assert!(h.partial_dir.is_dir() && h.partial_dir.join("video.mp4").is_file());
        assert_eq!(
            manifest_of(&h.partial_dir)["complete"],
            false,
            "partial manifest is never complete"
        );
        c.advance(2500);
        let o = r.stop(&h).unwrap();
        assert_eq!(
            (o.state, o.reason, o.duration_ms),
            (S::Done, Some(RecordReason::Requested), 2500)
        );
        assert_eq!(o.dir, final_dir(&d, &h.id));
        assert!(!h.partial_dir.exists());
        let m = manifest_of(&o.dir);
        assert_eq!(
            (
                m["complete"].clone(),
                m["state"].clone(),
                m["durationSec"].clone()
            ),
            (true.into(), "done".into(), 2.5.into())
        );
    }

    #[test]
    fn synthetic_manifest_keys_match_golden_fixture() {
        let d = tmp();
        let (mut r, _c) = synth();
        let h = r.start(spec(&d, 100)).unwrap();
        let o = r.stop(&h).unwrap();
        let ours = manifest_of(&o.dir);
        let gold: serde_json::Value = serde_json::from_str(include_str!(
            "../../record-manifest/shared-fixtures/complete.json"
        ))
        .unwrap();
        for k in [
            "schema",
            "version",
            "recordingId",
            "complete",
            "recovered",
            "state",
            "createdAt",
            "durationSec",
            "pausedSec",
            "segments",
            "tracks",
            "extensions",
        ] {
            assert!(ours.get(k).is_some(), "synthetic manifest lacks {k}");
            assert!(gold.get(k).is_some(), "fixture lacks {k}");
        }
        for k in ours.as_object().unwrap().keys() {
            assert!(
                gold.get(k).is_some() || k == "reason" && gold.get("reason").is_some(),
                "unknown manifest key {k}"
            );
        }
    }

    #[test]
    fn synthetic_pause_excludes_paused_time() {
        let d = tmp();
        let (mut r, c) = synth();
        let h = r.start(spec(&d, 1000)).unwrap();
        c.advance(3000);
        r.pause(&h).unwrap();
        assert_eq!(r.state(&h), S::Paused);
        c.advance(2000);
        r.resume(&h).unwrap();
        c.advance(3000);
        let o = r.stop(&h).unwrap();
        assert_eq!(o.duration_ms, 6000, "3s + paused 2s + 3s must record 6s");
        let m = manifest_of(&o.dir);
        assert_eq!(m["pausedSec"], 2.0);
        assert_eq!(m["segments"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn synthetic_stop_while_paused_excludes_open_pause() {
        let d = tmp();
        let (mut r, c) = synth();
        let h = r.start(spec(&d, 1000)).unwrap();
        c.advance(1000);
        r.pause(&h).unwrap();
        c.advance(9000);
        assert_eq!(r.stop(&h).unwrap().duration_ms, 1000);
    }

    #[test]
    fn synthetic_limit_reached_finishes_done_limit_reached() {
        let d = tmp();
        let (mut r, c) = synth();
        let h = r.start(spec(&d, 5)).unwrap();
        c.advance(4000);
        assert_eq!(r.state(&h), S::Recording);
        c.advance(1500);
        assert_eq!(r.state(&h), S::Done);
        let o = r.stop(&h).unwrap();
        assert_eq!(
            (o.state, o.reason),
            (S::Done, Some(RecordReason::LimitReached))
        );
        assert!(o.dir.ends_with(format!("{}.rec", h.id)));
        assert_eq!(manifest_of(&o.dir)["reason"], "limitReached");
    }

    #[test]
    fn synthetic_limit_counts_media_time_not_paused_time() {
        let d = tmp();
        let (mut r, c) = synth();
        let h = r.start(spec(&d, 5)).unwrap();
        c.advance(3000);
        r.pause(&h).unwrap();
        c.advance(60_000);
        assert_eq!(
            r.state(&h),
            S::Paused,
            "paused wall time must not hit the media limit"
        );
        r.resume(&h).unwrap();
        c.advance(2100);
        assert_eq!(r.state(&h), S::Done);
    }

    #[test]
    fn synthetic_stop_is_idempotent() {
        let d = tmp();
        let (mut r, c) = synth();
        let h = r.start(spec(&d, 100)).unwrap();
        c.advance(10);
        let a = r.stop(&h).unwrap();
        let b = r.stop(&h).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn synthetic_stop_with_reason_publishes_final_reason_without_patch() {
        let d = tmp();
        let (mut r, c) = synth();
        let h = r.start(spec(&d, 100)).unwrap();
        c.advance(1200);
        let o = r.stop_with_reason(&h, RecordReason::SessionEnded).unwrap();
        assert_eq!(
            (o.state, o.reason, o.duration_ms),
            (S::Done, Some(RecordReason::SessionEnded), 1200)
        );
        assert_eq!(o.dir, final_dir(&d, &h.id));
        assert!(!h.partial_dir.exists());
        let m = manifest_of(&o.dir);
        assert_eq!(m["complete"], true);
        assert_eq!(m["reason"], "sessionEnded");
        // Calling stop_with_reason again with a different reason stays idempotent.
        let again = r.stop_with_reason(&h, RecordReason::HostExit).unwrap();
        assert_eq!(again, o);
        assert_eq!(manifest_of(&o.dir)["reason"], "sessionEnded");

        // Also cover HostExit and an already-expired media limit followed by stop_with_reason.
        let h2 = r.start(spec(&d, 5)).unwrap();
        c.advance(1000);
        r.pause(&h2).unwrap();
        c.advance(500);
        let o2 = r.stop_with_reason(&h2, RecordReason::HostExit).unwrap();
        assert_eq!(
            (o2.state, o2.reason),
            (S::Done, Some(RecordReason::HostExit))
        );
        assert_eq!(o2.duration_ms, 1000);
        assert_eq!(manifest_of(&o2.dir)["reason"], "hostExit");

        let h3 = r.start(spec(&d, 5)).unwrap();
        c.advance(6000);
        let o3 = r.stop_with_reason(&h3, RecordReason::HostExit).unwrap();
        assert_eq!(
            (o3.state, o3.reason),
            (S::Done, Some(RecordReason::LimitReached))
        );
        assert_eq!(manifest_of(&o3.dir)["reason"], "limitReached");
    }

    #[test]
    fn synthetic_pause_after_stop_is_wrong_state() {
        let d = tmp();
        let (mut r, _c) = synth();
        let h = r.start(spec(&d, 100)).unwrap();
        r.stop(&h).unwrap();
        assert!(matches!(r.pause(&h), Err(RecordError::WrongState { .. })));
    }

    #[test]
    fn synthetic_second_start_while_live_is_refused_then_allowed_after_stop() {
        let d = tmp();
        let (mut r, _c) = synth();
        let h = r.start(spec(&d, 100)).unwrap();
        assert!(matches!(
            r.start(spec(&d, 100)),
            Err(RecordError::WrongState { .. })
        ));
        r.stop(&h).unwrap();
        let h2 = r.start(spec(&d, 100)).unwrap();
        assert_ne!(h.id, h2.id);
    }

    #[test]
    fn synthetic_injected_start_failure_leaves_nothing_final() {
        let d = tmp();
        let (mut r, _c) = synth();
        r.fail_next_start = true;
        assert_eq!(r.start(spec(&d, 100)), Err(RecordError::SourceFailed));
        assert!(
            std::fs::read_dir(&d).unwrap().all(|e| !e
                .unwrap()
                .path()
                .to_string_lossy()
                .ends_with(".rec"))
        );
        assert!(
            r.start(spec(&d, 100)).is_ok(),
            "a failed start frees the slot"
        );
    }

    #[test]
    fn synthetic_injected_finalize_failure_keeps_partial() {
        let d = tmp();
        let (mut r, _c) = synth();
        let h = r.start(spec(&d, 100)).unwrap();
        r.fail_finalize = true;
        let o = r.stop(&h).unwrap();
        assert_eq!(o.state, S::Failed);
        assert!(h.partial_dir.is_dir());
        assert!(!final_dir(&d, &h.id).exists());
    }

    #[test]
    fn synthetic_injected_crash_leaves_marked_recoverable_partial() {
        let d = tmp();
        let (mut r, c) = synth();
        let h = r.start(spec(&d, 100)).unwrap();
        c.advance(1200);
        r.inject_crash();
        assert_eq!(r.state(&h), S::Failed);
        assert_eq!(list_recoverable(&d).unwrap(), vec![h.partial_dir.clone()]);
        let m = manifest_of(&h.partial_dir);
        assert_eq!(
            (m["complete"].clone(), m["recovered"].clone()),
            (false.into(), true.into())
        );
        assert_eq!(m["reason"], "crash");
        assert!(!final_dir(&d, &h.id).exists());
        let o = r.stop(&h).unwrap();
        assert_eq!((o.state, o.reason), (S::Failed, Some(RecordReason::Crash)));
        assert!(
            h.partial_dir.exists(),
            "stop after a crash must not delete the partial"
        );
    }

    #[test]
    fn simulated_files_are_labelled_placeholder() {
        let d = tmp();
        let (mut r, _c) = synth();
        let h = r.start(spec(&d, 100)).unwrap();
        let body = std::fs::read_to_string(h.partial_dir.join("video.mp4")).unwrap();
        assert!(body.contains("SIMULATED"));
        assert_eq!(manifest_of(&h.partial_dir)["extensions"]["simulated"], true);
    }

    #[test]
    fn error_code_reason_table() {
        assert_eq!(RecordError::IndicatorFailed.reason(), "indicatorFailed");
        assert_eq!(RecordError::Unsupported.code(), "unsupported");
        assert_eq!(
            RecordError::InsecureDir("mode").reason(),
            "storageUnavailable"
        );
    }
}
